use crate::ir::{BlockId, FunctionBody, InstId, InstructionKind, IrTy, Operand};

use super::dom::DomInfo;

/// 前置条件：所有基本块均从入口 BlockId(0) 可达（先执行 uce）。
pub(super) fn run(body: &mut FunctionBody) -> bool {
    let allocas = collect_promotable(body);
    if allocas.is_empty() {
        return false;
    }

    let dom = DomInfo::new(body);
    let mut phi_var = Vec::new(); // 第 i 个新增的 phi 对应的是哪一个可提升的 alloca
    for (alloca_id, &alloca) in allocas.iter().enumerate() {
        insert_phis(body, &dom, alloca_id, alloca, &mut phi_var);
    }

    let mut alloca_index = vec![None; body.instructions.len() - phi_var.len()];
    for (alloca_id, &id) in allocas.iter().enumerate() {
        alloca_index[usize::from(id)] = Some(alloca_id);
    }
    let edits = vec![Edit::Keep; body.instructions.len()];
    let mut renamer = Renamer {
        body,
        dom: &dom,
        alloca_index: &alloca_index,
        phi_var: &phi_var,
        stacks: vec![Vec::new(); allocas.len()],
        edits,
    };
    renamer.rename_block(BlockId(0));
    renamer.apply();
    true
}

fn collect_promotable(body: &FunctionBody) -> Vec<InstId> {
    let Some(entry) = body.blocks.first() else {
        return Vec::new();
    };

    let mut promotable = vec![false; body.instructions.len()];
    for &id in &entry.instructions {
        if let InstructionKind::Alloca { ty } = &body.instructions[usize::from(id)].kind
            && matches!(ty, IrTy::I1 | IrTy::I32 | IrTy::Ptr)
        {
            promotable[usize::from(id)] = true;
        }
    }

    let mut disqualify = |operand: Operand| {
        if let Operand::Instruction(id) = operand {
            promotable[usize::from(id)] = false;
        }
    };

    for block in &body.blocks {
        for &id in &block.instructions {
            match &body.instructions[usize::from(id)].kind {
                InstructionKind::Load { ty, ptr } => {
                    if !matches_alloca_ty(body, *ptr, ty) {
                        disqualify(*ptr);
                    }
                }
                InstructionKind::Store { ty, value, ptr } => {
                    disqualify(*value);
                    if !matches_alloca_ty(body, *ptr, ty) {
                        disqualify(*ptr);
                    }
                }
                kind => kind.for_each_operand(&mut disqualify),
            }
        }
        block
            .terminator
            .as_ref()
            .expect("block must have a terminator")
            .for_each_operand(&mut disqualify);
    }

    entry
        .instructions
        .iter()
        .copied()
        .filter(|&id| promotable[usize::from(id)])
        .collect()
}

fn matches_alloca_ty(body: &FunctionBody, ptr: Operand, ty: &IrTy) -> bool {
    let Operand::Instruction(id) = ptr else {
        return false;
    };
    matches!(
        &body.instructions[usize::from(id)].kind,
        InstructionKind::Alloca { ty: alloca_ty } if alloca_ty == ty
    )
}

fn compute_def_and_live_in(
    body: &FunctionBody,
    dom: &DomInfo,
    alloca: InstId,
) -> (Vec<BlockId>, Vec<bool>) {
    let block_count = body.blocks.len();
    let target = Operand::Instruction(alloca);
    let mut def_blocks = Vec::new();
    let mut is_def = vec![false; block_count];
    let mut live_in = vec![false; block_count];
    let mut worklist = Vec::new();

    for (block_idx, block) in body.blocks.iter().enumerate() {
        let block_id = BlockId(block_idx as u32);
        for &id in &block.instructions {
            match &body.instructions[usize::from(id)].kind {
                InstructionKind::Load { ptr, .. } if *ptr == target => {
                    if !is_def[block_idx] && !live_in[block_idx] {
                        live_in[block_idx] = true;
                        worklist.push(block_id);
                    }
                }
                InstructionKind::Store { ptr, .. } if *ptr == target => {
                    if !is_def[block_idx] {
                        is_def[block_idx] = true;
                        def_blocks.push(block_id);
                    }
                }
                _ => {}
            }
        }
    }

    while let Some(block) = worklist.pop() {
        for &pred in dom.preds(block) {
            let pred_idx = usize::from(pred);
            if !is_def[pred_idx] && !live_in[pred_idx] {
                live_in[pred_idx] = true;
                worklist.push(pred);
            }
        }
    }

    (def_blocks, live_in)
}

fn insert_phis(
    body: &mut FunctionBody,
    dom: &DomInfo,
    alloca_id: usize,
    alloca: InstId,
    phi_var: &mut Vec<usize>,
) {
    let (mut worklist, live_in) = compute_def_and_live_in(body, dom, alloca);
    let InstructionKind::Alloca { ty } = &body.instructions[usize::from(alloca)].kind else {
        unreachable!("promotable instruction must be an alloca");
    };
    let ty = ty.clone();

    let block_count = body.blocks.len();
    let mut has_phi = vec![false; block_count];
    let mut in_worklist = vec![false; block_count];
    for &block in &worklist {
        in_worklist[usize::from(block)] = true;
    }

    while let Some(block) = worklist.pop() {
        for &frontier in dom.df(block) {
            let index = usize::from(frontier);
            if has_phi[index] || !live_in[index] {
                continue;
            }
            let phi = body.insert_phi(frontier, ty.clone(), Vec::new());
            debug_assert_eq!(usize::from(phi), body.instructions.len() - 1);
            phi_var.push(alloca_id);
            has_phi[index] = true;
            if !in_worklist[index] {
                in_worklist[index] = true;
                worklist.push(frontier);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Edit {
    Keep,
    Remove,
    Replace(Operand),
}

struct Renamer<'a> {
    body: &'a mut FunctionBody,
    dom: &'a DomInfo,
    alloca_index: &'a [Option<usize>],
    phi_var: &'a [usize],
    stacks: Vec<Vec<Operand>>,
    edits: Vec<Edit>,
}

impl Renamer<'_> {
    fn rename_block(&mut self, block: BlockId) {
        let mut pushed = Vec::new();
        let block_data = &self.body.blocks[usize::from(block)];

        for &id in &block_data.instructions {
            let id_idx = usize::from(id);
            match self.body.instructions[id_idx].kind {
                InstructionKind::Phi { .. }
                    if let Some(offset) = id_idx.checked_sub(self.alloca_index.len()) =>
                {
                    let alloca_id = self.phi_var[offset];
                    self.stacks[alloca_id].push(Operand::Instruction(id));
                    pushed.push(alloca_id);
                }
                InstructionKind::Alloca { .. } if self.alloca_index[id_idx].is_some() => {
                    self.edits[id_idx] = Edit::Remove;
                }
                InstructionKind::Load {
                    ptr: Operand::Instruction(ptr),
                    ..
                } if let Some(alloca_id) = self.alloca_index[usize::from(ptr)] => {
                    let value = *self.stacks[alloca_id]
                        .last()
                        .expect("promoted alloca must be defined before load");
                    self.edits[id_idx] = Edit::Replace(value);
                }
                InstructionKind::Store {
                    value,
                    ptr: Operand::Instruction(ptr),
                    ..
                } if let Some(alloca_id) = self.alloca_index[usize::from(ptr)] => {
                    self.stacks[alloca_id].push(resolve_operand(value, &self.edits));
                    pushed.push(alloca_id);
                    self.edits[id_idx] = Edit::Remove;
                }
                _ => {}
            }
        }

        let succs = block_data
            .terminator
            .as_ref()
            .expect("block must have a terminator")
            .successors();
        for succ in succs {
            for &id in &self.body.blocks[usize::from(succ)].instructions {
                let id_idx = usize::from(id);
                let InstructionKind::Phi { incoming, .. } =
                    &mut self.body.instructions[id_idx].kind
                else {
                    break;
                };
                if let Some(offset) = id_idx.checked_sub(self.alloca_index.len()) {
                    let alloca_id = self.phi_var[offset];
                    let value = *self.stacks[alloca_id]
                        .last()
                        .expect("promoted alloca must be defined on every path to live phi");
                    incoming.push((block, value));
                }
            }
        }

        for &child in self.dom.dom_children(block) {
            self.rename_block(child);
        }

        for alloca_id in pushed {
            self.stacks[alloca_id].pop();
        }
    }

    fn apply(self) {
        let rewrite = |operand: &mut Operand| *operand = resolve_operand(*operand, &self.edits);
        for block in &mut self.body.blocks {
            block
                .instructions
                .retain(|&id| matches!(self.edits[usize::from(id)], Edit::Keep));
            for &id in &block.instructions {
                self.body.instructions[usize::from(id)]
                    .kind
                    .for_each_operand_mut(rewrite);
            }
            block
                .terminator
                .as_mut()
                .expect("block must have a terminator")
                .for_each_operand_mut(rewrite);
        }
    }
}

fn resolve_operand(operand: Operand, edits: &[Edit]) -> Operand {
    if let Operand::Instruction(id) = operand
        && let Edit::Replace(replacement) = edits[usize::from(id)]
    {
        replacement
    } else {
        operand
    }
}

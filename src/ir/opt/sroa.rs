mod expand_copy;

use crate::ir::{
    Constant, FunctionBody, InstId, Instruction, InstructionKind, IrTy, Operand, StructDef,
};

const MAX_SCALARS: usize = 16;

type FieldPath = Vec<u32>;

struct Leaf {
    path: FieldPath,
    ty: IrTy,
}

struct Candidate {
    root: InstId,
    leaves: Vec<Leaf>,
    addresses: Vec<(InstId, FieldPath)>,
}

struct Analyzer<'a> {
    body: &'a FunctionBody,
    structs: &'a [StructDef],
    users: Vec<Vec<Option<InstId>>>,
    copies: &'a [bool],
}

pub(super) fn run(body: &mut FunctionBody, structs: &[StructDef]) -> bool {
    expand_copy::run(body, structs);
    let candidates = analyze(body, structs, &[]);
    if candidates.is_empty() {
        return false;
    }

    let mut remove = vec![false; body.instructions.len()];
    let mut replacements = vec![None; body.instructions.len()];
    let mut allocas = Vec::new();
    for candidate in candidates {
        remove[usize::from(candidate.root)] = true;
        let mut slots = Vec::with_capacity(candidate.leaves.len());
        for Leaf { path, ty } in candidate.leaves {
            let id = InstId(body.instructions.len() as u32);
            body.instructions.push(Instruction {
                kind: InstructionKind::Alloca { ty },
                result_ty: Some(IrTy::Ptr),
            });
            allocas.push(id);
            slots.push((path, id));
        }
        // 中间结构体的地址只用于派生字段，无须分配栈槽。
        for (id, path) in candidate.addresses {
            remove[usize::from(id)] = true;
            if let Some(&(_, slot)) = slots.iter().find(|(field, _)| *field == path) {
                replacements[usize::from(id)] = Some(slot);
            }
        }
    }

    for block in &mut body.blocks {
        block.instructions.retain(|&id| !remove[usize::from(id)]);
        for &id in &block.instructions {
            if let InstructionKind::Load { ptr, .. } | InstructionKind::Store { ptr, .. } =
                &mut body.instructions[usize::from(id)].kind
                && let Operand::Instruction(address) = ptr
                && let Some(slot) = replacements[usize::from(*address)]
            {
                *address = slot;
            }
        }
    }
    body.blocks[0].instructions.splice(..0, allocas);
    true
}

/// 每个根对象独立分析，任一派生地址不满足条件就放弃整个对象。
fn analyze(body: &FunctionBody, structs: &[StructDef], copies: &[bool]) -> Vec<Candidate> {
    let Some(entry) = body.blocks.first() else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    let mut analyzer = None;
    for &root in &entry.instructions {
        let InstructionKind::Alloca {
            ty: ty @ IrTy::Struct(_),
        } = &body.instructions[usize::from(root)].kind
        else {
            continue;
        };
        let analyzer = analyzer.get_or_insert_with(|| Analyzer {
            body,
            structs,
            users: collect_users(body),
            copies,
        });
        let mut path = Vec::new();
        let mut leaves = Vec::new();
        if !analyzer.collect_leaves(ty, &mut path, &mut leaves) {
            continue;
        }
        let mut addresses = Vec::new();
        if analyzer
            .collect_addresses(root, ty, &mut path, &mut addresses)
            .is_some()
        {
            candidates.push(Candidate {
                root,
                leaves,
                addresses,
            });
        }
    }
    candidates
}

fn collect_users(body: &FunctionBody) -> Vec<Vec<Option<InstId>>> {
    // 只索引仍在基本块中的使用，None 表示终结指令。
    let mut users = vec![Vec::new(); body.instructions.len()];
    for block in &body.blocks {
        for &id in &block.instructions {
            body.instructions[usize::from(id)]
                .kind
                .for_each_operand(|operand| {
                    if let Operand::Instruction(def) = operand {
                        users[usize::from(def)].push(Some(id));
                    }
                });
        }
        if let Some(terminator) = &block.terminator {
            terminator.for_each_operand(|operand| {
                if let Operand::Instruction(def) = operand {
                    users[usize::from(def)].push(None);
                }
            });
        }
    }

    users
}

impl Analyzer<'_> {
    fn collect_addresses(
        &self,
        id: InstId,
        ty: &IrTy,
        path: &mut FieldPath,
        addresses: &mut Vec<(InstId, FieldPath)>,
    ) -> Option<()> {
        let address = Operand::Instruction(id);
        for &user in &self.users[usize::from(id)] {
            let user = user?; // 不允许 terminator
            let copy = self.copies.get(usize::from(user)).copied().unwrap_or(false);
            match &self.body.instructions[usize::from(user)].kind {
                InstructionKind::Load { ty: access, .. }
                    if (!ty.is_aggregate() || copy) && access == ty => {}
                InstructionKind::Store {
                    ty: access,
                    value,
                    ptr,
                } if *ptr == address
                    && *value != address
                    && (!ty.is_aggregate() || copy)
                    && access == ty => {}
                // gep 产生新的地址
                InstructionKind::GetElementPtr {
                    source_ty,
                    ptr,
                    indices,
                } if *ptr == address && source_ty == ty => {
                    let [
                        Operand::Constant(Constant::I32(0)),
                        Operand::Constant(Constant::I32(index)),
                    ] = indices.as_slice()
                    else {
                        return None;
                    };
                    let IrTy::Struct(s) = ty else { return None };
                    let field = self.structs[u32::from(*s) as usize]
                        .fields
                        .as_ref()?
                        .get(*index as usize)?;
                    path.push(*index);
                    addresses.push((user, path.clone()));
                    self.collect_addresses(user, field, path, addresses)?;
                    path.pop();
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn collect_leaves(&self, ty: &IrTy, path: &mut FieldPath, leaves: &mut Vec<Leaf>) -> bool {
        match ty {
            IrTy::I1 | IrTy::I32 | IrTy::Ptr => {
                if leaves.len() == MAX_SCALARS {
                    return false;
                }
                leaves.push(Leaf {
                    path: path.clone(),
                    ty: ty.clone(),
                });
            }
            IrTy::Struct(id) => {
                let Some(fields) = &self.structs[u32::from(*id) as usize].fields else {
                    return false;
                };
                if fields.is_empty() {
                    return false;
                }
                for (index, field) in fields.iter().enumerate() {
                    path.push(index as u32);
                    if !self.collect_leaves(field, path, leaves) {
                        return false;
                    }
                    path.pop();
                }
            }
            IrTy::Array { .. } | IrTy::Void => return false,
        }
        true
    }
}

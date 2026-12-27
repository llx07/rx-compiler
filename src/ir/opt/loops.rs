use std::cmp::Reverse;

use super::dom::DomInfo;
use crate::ir::{BasicBlock, BlockId, FunctionBody, InstructionKind, Operand, Terminator};

pub(super) struct NaturalLoop {
    pub header: BlockId,
    /// 按支配树先序排列，循环头在首位。
    pub blocks: Vec<BlockId>,
}

impl NaturalLoop {
    /// 复用或创建循环前置块。新增块后需重新计算支配关系和循环信息。
    pub(super) fn ensure_preheader(&self, body: &mut FunctionBody, dom: &DomInfo) -> BlockId {
        let header = self.header;
        let external: Vec<_> = dom
            .preds(header)
            .iter()
            .copied()
            .filter(|&pred| !dom.dominates(header, pred))
            .collect();

        // 只有一个无条件跳转前驱，直接复用
        if let &[pred] = external.as_slice()
            && matches!(
                body.blocks[usize::from(pred)].terminator,
                Some(Terminator::Br(_))
            )
        {
            return pred;
        }

        // 创建新的 preheader 并调整前驱
        let preheader = BlockId(body.blocks.len() as u32);
        body.blocks.push(BasicBlock {
            instructions: Vec::new(),
            terminator: Some(Terminator::Br(header)),
        });
        for pred in external {
            body.blocks[usize::from(pred)]
                .terminator
                .as_mut()
                .unwrap()
                .for_each_successor_mut(|target| {
                    if *target == header {
                        *target = preheader;
                    }
                });
        }

        // 处理 header 的 phi
        let header = usize::from(header);
        for i in 0..body.blocks[header].instructions.len() {
            let index = usize::from(body.blocks[header].instructions[i]);
            let InstructionKind::Phi { ty, incoming } = &mut body.instructions[index].kind else {
                break;
            };
            let inputs: Vec<_> = incoming
                .extract_if(.., |(pred, _)| !dom.dominates(self.header, *pred))
                .collect();
            let ty = ty.clone();
            let phi = body.insert_phi(preheader, ty, inputs);
            let InstructionKind::Phi { incoming, .. } = &mut body.instructions[index].kind else {
                unreachable!()
            };
            incoming.push((preheader, Operand::Instruction(phi)));
        }
        preheader
    }
}

/// 内层循环头受外层循环头支配，按先序编号降序排列即可优先处理内层循环。
pub(super) fn find_loops(body: &FunctionBody, dom: &DomInfo) -> Vec<NaturalLoop> {
    let mut loops = Vec::new();
    let mut members = vec![false; body.blocks.len()];
    let mut worklist = Vec::new();
    for index in 0..body.blocks.len() {
        let header = BlockId(index as u32);
        // 合并同一循环头的所有回边，反向搜索到循环头为止。
        for &pred in dom.preds(header) {
            if dom.dominates(header, pred) {
                worklist.push(pred);
            }
        }
        if worklist.is_empty() {
            continue;
        }

        let mut blocks = vec![header];
        members[index] = true;
        while let Some(block) = worklist.pop() {
            let member = &mut members[usize::from(block)];
            if !*member {
                *member = true;
                blocks.push(block);
                worklist.extend_from_slice(dom.preds(block));
            }
        }
        for &block in &blocks {
            members[usize::from(block)] = false;
        }
        blocks.sort_unstable_by_key(|&block| dom.preorder(block));
        loops.push(NaturalLoop { header, blocks });
    }

    loops.sort_unstable_by_key(|l| Reverse(dom.preorder(l.header)));
    loops
}

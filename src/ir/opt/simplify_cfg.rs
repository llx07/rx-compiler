use std::mem;

use crate::ir::{BlockId, Constant, FunctionBody, Operand, Terminator};

/// UCE removes disconnected blocks and compacts the block table after this pass.
pub(super) fn run(body: &mut FunctionBody) -> bool {
    let mut changed = fold_branches(body);
    let mut preds = body.predecessors();

    for index in 0..body.blocks.len() {
        let block = BlockId(index as u32);
        let Some(Terminator::Br(target)) = body.blocks[index].terminator else {
            continue;
        };
        if block == target {
            continue;
        }

        if target != BlockId(0)
            && preds[usize::from(target)] == [block]
            && body.blocks[usize::from(target)]
                .phi_incomings(&body.instructions)
                .next()
                .is_none()
        {
            merge_successor(body, &mut preds, block, target);
            changed = true;
        } else if block != BlockId(0) && body.blocks[index].instructions.is_empty() {
            changed |= bypass_empty_block(body, &mut preds, block, target);
        }
    }
    changed
}

/// 折叠常量和目标一样的 condbr
fn fold_branches(body: &mut FunctionBody) -> bool {
    let mut changed = false;
    for index in 0..body.blocks.len() {
        let Some(Terminator::CondBr {
            condition,
            then_block,
            else_block,
        }) = body.blocks[index].terminator
        else {
            continue;
        };
        let (target, dropped) = match condition {
            Operand::Constant(Constant::I1(true)) => (then_block, else_block),
            Operand::Constant(Constant::I1(false)) => (else_block, then_block),
            _ if then_block == else_block => (then_block, else_block),
            _ => continue,
        };
        body.blocks[index].terminator = Some(Terminator::Br(target));
        body.blocks[usize::from(dropped)].for_each_phi_incoming_mut(
            &mut body.instructions,
            |incoming| {
                let removed = incoming
                    .iter()
                    .position(|&(pred, _)| pred == BlockId(index as u32))
                    .expect("phi must have an incoming value for the removed edge");
                incoming.remove(removed);
            },
        );
        changed = true;
    }
    changed
}

/// 基本块合并，保证该块内没有 phi
fn merge_successor(
    body: &mut FunctionBody,
    preds: &mut [Vec<BlockId>],
    from: BlockId,
    to: BlockId,
) {
    let successor = &mut body.blocks[usize::from(to)];
    let instructions = mem::take(&mut successor.instructions);
    let terminator = successor.terminator.take().unwrap();
    preds[usize::from(to)].clear();

    for target in terminator.successors() {
        for pred in &mut preds[usize::from(target)] {
            if *pred == to {
                *pred = from;
            }
        }
        body.blocks[usize::from(target)].for_each_phi_incoming_mut(
            &mut body.instructions,
            |incoming| {
                for (pred, _) in incoming {
                    if *pred == to {
                        *pred = from;
                    }
                }
            },
        );
    }

    let block = &mut body.blocks[usize::from(from)];
    block.instructions.extend(instructions);
    block.terminator = Some(terminator);
}

fn bypass_empty_block(
    body: &mut FunctionBody,
    preds: &mut [Vec<BlockId>],
    block: BlockId,
    target: BlockId,
) -> bool {
    let sources = &preds[usize::from(block)];
    if sources.is_empty() {
        return false;
    }
    
    // 绕过 block 后，sources 中的每个前驱都会直接跳到 target，
    // 并沿新边传入原先由 block 提供的 phi 值。
    // 如果该前驱已有一条边向 target 传入不同的值，就保留 block。
    for incoming in body.blocks[usize::from(target)].phi_incomings(&body.instructions) {
        let value = incoming.iter().find(|&&(pred, _)| pred == block).unwrap().1;
        if incoming
            .iter()
            .any(|&(pred, operand)| operand != value && sources.contains(&pred))
        {
            return false;
        }
    }

    let sources = mem::take(&mut preds[usize::from(block)]);
    for &source in &sources {
        body.blocks[usize::from(source)]
            .terminator
            .as_mut()
            .unwrap()
            .for_each_successor_mut(|successor| {
                if *successor == block {
                    *successor = target;
                }
            });
    }
    body.blocks[usize::from(target)].for_each_phi_incoming_mut(
        &mut body.instructions,
        |incoming| {
            let index = incoming
                .iter()
                .position(|&(pred, _)| pred == block)
                .unwrap();
            let (_, value) = incoming.remove(index);
            incoming.extend(sources.iter().map(|&source| (source, value)));
        },
    );
    preds[usize::from(target)].retain(|&pred| pred != block);
    preds[usize::from(target)].extend(sources);
    body.blocks[usize::from(block)].terminator = None;
    true
}

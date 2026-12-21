use crate::ir::{BlockId, Constant, FunctionBody, InstructionKind, Operand, Terminator};

pub(super) fn run(body: &mut FunctionBody) {
    if body.blocks.is_empty() {
        return;
    }

    let entry = BlockId(0);
    let mut reachable = vec![false; body.blocks.len()];
    let mut worklist = vec![entry];
    reachable[usize::from(entry)] = true;

    while let Some(block) = worklist.pop() {
        let mut visit = |target: BlockId| {
            let index = usize::from(target);
            if !reachable[index] {
                reachable[index] = true;
                worklist.push(target);
            }
        };
        let terminator = body.blocks[usize::from(block)]
            .terminator
            .as_mut()
            .expect("block must have a terminator");
        // 折叠常量分支
        if let Terminator::CondBr {
            condition: Operand::Constant(Constant::I1(condition)),
            then_block,
            else_block,
        } = *terminator
        {
            let (target, dropped) = if condition {
                (then_block, else_block)
            } else {
                (else_block, then_block)
            };
            *terminator = Terminator::Br(target);
            visit(target);
            // 折叠常量分支时，删掉被取消的那条边对应的传入项
            for id in &body.blocks[usize::from(dropped)].instructions {
                let InstructionKind::Phi { incoming, .. } =
                    &mut body.instructions[u32::from(*id) as usize].kind
                else {
                    break;
                };
                let index = incoming
                    .iter()
                    .position(|(predecessor, _)| *predecessor == block)
                    .expect("phi must have an incoming value for the removed edge");
                incoming.remove(index);
            }
            continue;
        }

        match *terminator {
            Terminator::Br(target) => visit(target),
            Terminator::CondBr {
                then_block,
                else_block,
                ..
            } => {
                visit(then_block);
                visit(else_block);
            }
            Terminator::Ret(_) => {}
        }
    }

    if reachable.iter().all(|&is_reachable| is_reachable) {
        return;
    }

    let mut remap = vec![None; body.blocks.len()];
    let reachable_blocks = reachable
        .iter()
        .enumerate()
        .filter_map(|(index, &is_reachable)| is_reachable.then_some(index));
    for (new_index, old_index) in reachable_blocks.enumerate() {
        remap[old_index] = Some(BlockId(new_index as u32));
    }

    let mut reachable = reachable.into_iter();
    let remap_target = |target: &mut BlockId| {
        *target =
            remap[usize::from(*target)].expect("successor of a reachable block must be reachable");
    };
    let instructions = &mut body.instructions;
    body.blocks.retain_mut(|block| {
        if !reachable.next().unwrap() {
            return false;
        }

        // 重新修正 phi 的前驱
        for id in &block.instructions {
            let InstructionKind::Phi { incoming, .. } =
                &mut instructions[u32::from(*id) as usize].kind
            else {
                break;
            };
            incoming.retain_mut(|(predecessor, _)| {
                if let Some(new) = remap[usize::from(*predecessor)] {
                    *predecessor = new;
                    true
                } else {
                    false
                }
            });
        }

        match block.terminator.as_mut().unwrap() {
            Terminator::Br(target) => remap_target(target),
            Terminator::CondBr {
                then_block,
                else_block,
                ..
            } => {
                remap_target(then_block);
                remap_target(else_block);
            }
            Terminator::Ret(_) => {}
        }
        true
    });
}

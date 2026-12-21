use crate::ir::{BlockId, Constant, FunctionBody, Operand, Terminator};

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
        match *terminator {
            Terminator::Br(target) => visit(target),
            Terminator::CondBr {
                condition: Operand::Constant(Constant::I1(condition)),
                then_block,
                else_block,
            } => {
                let target = if condition { then_block } else { else_block };
                *terminator = Terminator::Br(target);
                visit(target);
            }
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
    body.blocks.retain_mut(|block| {
        if !reachable.next().unwrap() {
            return false;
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
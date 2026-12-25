use crate::ir::{BlockId, FunctionBody};

pub(super) fn run(body: &mut FunctionBody) -> bool {
    if body.blocks.is_empty() {
        return false;
    }

    let entry = BlockId(0);
    let mut reachable = vec![false; body.blocks.len()];
    let mut worklist = vec![entry];
    reachable[usize::from(entry)] = true;

    while let Some(block) = worklist.pop() {
        let terminator = body.blocks[usize::from(block)]
            .terminator
            .as_ref()
            .expect("block must have a terminator");
        for target in terminator.successors() {
            let index = usize::from(target);
            if !reachable[index] {
                reachable[index] = true;
                worklist.push(target);
            }
        }
    }

    if reachable.iter().all(|&is_reachable| is_reachable) {
        return false;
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
        block.for_each_phi_incoming_mut(instructions, |incoming| {
            incoming.retain_mut(|(predecessor, _)| {
                if let Some(new) = remap[usize::from(*predecessor)] {
                    *predecessor = new;
                    true
                } else {
                    false
                }
            });
        });

        block
            .terminator
            .as_mut()
            .unwrap()
            .for_each_successor_mut(remap_target);
        true
    });
    true
}

use std::collections::HashSet;

use crate::codegen::mir::{BlockId, VReg, VirtualFunction};

#[derive(Debug, Default)]
pub(super) struct BlockLiveness {
    /// 第一条指令执行前的活跃值，入口块此时已接收参数。
    pub live_in: HashSet<VReg>,
    pub live_out: HashSet<VReg>,
}

pub(super) fn analyze(function: &VirtualFunction, rpo: &[BlockId]) -> Vec<BlockLiveness> {
    let mut liveness = Vec::with_capacity(function.blocks.len());
    let mut defs = Vec::with_capacity(function.blocks.len());

    // 先找出各块在首次定义前读取的值，作为 live_in 的初值。
    for block in &function.blocks {
        let mut live = BlockLiveness::default();
        let mut defined = HashSet::new();
        block.terminator.for_each_use(|reg| {
            live.live_in.insert(reg);
        });
        for inst in block.instructions.iter().rev() {
            // 逆向处理并行复制时，先移除所有目标，再加入所有源。
            inst.for_each_def(|reg| {
                defined.insert(reg);
                live.live_in.remove(&reg);
            });
            inst.for_each_use(|reg| {
                live.live_in.insert(reg);
            });
        }
        liveness.push(live);
        defs.push(defined);
    }

    // 后继的 live_in 只会增长，沿回边反复传播直到收敛。
    loop {
        let mut changed = false;
        for &id in rpo.iter().rev() {
            let i = usize::from(id);
            let block = &function.blocks[i];
            let mut live_out = std::mem::take(&mut liveness[i].live_out);
            block.terminator.for_each_successor(|target| {
                live_out.extend(&liveness[usize::from(target)].live_in);
            });

            let live = &mut liveness[i];
            let previous = live.live_in.len();
            live.live_in.extend(live_out.difference(&defs[i]));
            live.live_out = live_out;
            changed |= live.live_in.len() != previous;
        }
        if !changed {
            return liveness;
        }
    }
}

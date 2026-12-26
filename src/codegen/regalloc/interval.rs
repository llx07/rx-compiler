use std::collections::HashMap;

use super::liveness;
use crate::codegen::mir::{BlockId, Instruction, Operand, Terminator, VReg, VirtualFunction};
use crate::codegen::register::Register;

#[derive(Debug)]
pub(super) struct Interval {
    pub reg: VReg,
    pub start: usize,
    pub end: usize,
    pub crosses_call: bool,
    pub preferred: Option<Register>,
}

fn reverse_postorder(function: &VirtualFunction) -> Vec<BlockId> {
    fn dfs(
        function: &VirtualFunction,
        id: BlockId,
        visited: &mut [bool],
        order: &mut Vec<BlockId>,
    ) {
        let i = usize::from(id);
        if visited[i] {
            return;
        }
        visited[i] = true;
        function.blocks[i]
            .terminator
            .for_each_successor(|succ| dfs(function, succ, visited, order));
        order.push(id);
    }

    let mut visited = vec![false; function.blocks.len()];
    let mut order = Vec::with_capacity(function.blocks.len());
    dfs(function, BlockId(0), &mut visited, &mut order);
    order.reverse();
    order
}

fn touch(intervals: &mut HashMap<VReg, Interval>, reg: VReg, pos: usize) -> &mut Interval {
    let interval = intervals.entry(reg).or_insert(Interval {
        reg,
        start: pos,
        end: pos,
        crosses_call: false,
        preferred: None,
    });
    interval.start = interval.start.min(pos);
    interval.end = interval.end.max(pos);
    interval
}

pub(super) fn build_intervals(function: &VirtualFunction) -> Vec<Interval> {
    let rpo = reverse_postorder(function);
    let mut liveness = liveness::analyze(function, &rpo);

    let mut intervals = HashMap::new();
    for (index, &reg) in function.params.iter().enumerate() {
        touch(&mut intervals, reg, 0).preferred = Register::ARGUMENT_REGISTERS.get(index).copied();
    }

    // 闭区间中奇数位置读、偶数位置写，终结指令也占两个位置。
    let mut start = 1;
    for id in rpo {
        let i = usize::from(id);
        let block = &function.blocks[i];
        let end = start + block.instructions.len() * 2 + 1;
        let mut live = std::mem::take(&mut liveness[i].live_out);
        for &reg in &live {
            touch(&mut intervals, reg, end);
        }
        block.terminator.for_each_use(|reg| {
            live.insert(reg);
            let interval = touch(&mut intervals, reg, end - 1);
            if matches!(block.terminator, Terminator::Ret(_)) {
                interval.preferred.get_or_insert(Register::A0);
            }
        });

        for (index, inst) in block.instructions.iter().enumerate().rev() {
            let read = start + index * 2;
            inst.for_each_def(|reg| {
                live.remove(&reg);
                touch(&mut intervals, reg, read + 1);
            });
            // 此时已排除调用结果，还未加入仅用于本次传参的值。
            if let Instruction::Call { args, dst, .. } = inst {
                for reg in &live {
                    intervals.get_mut(reg).unwrap().crosses_call = true;
                }
                // 定义处的偏好覆盖使用处的偏好。
                if let Some(reg) = dst {
                    intervals.get_mut(reg).unwrap().preferred = Some(Register::A0);
                }
                for (arg, physical) in args.iter().zip(Register::ARGUMENT_REGISTERS) {
                    if let Operand::Location(reg) = arg {
                        touch(&mut intervals, *reg, read)
                            .preferred
                            .get_or_insert(physical);
                    }
                }
            }
            inst.for_each_use(|reg| {
                live.insert(reg);
                touch(&mut intervals, reg, read);
            });
        }
        for &reg in &live {
            touch(&mut intervals, reg, start);
        }
        start = end + 1;
    }
    let mut intervals: Vec<_> = intervals.into_values().collect();
    intervals.sort_unstable_by_key(|interval| (interval.start, interval.reg.0));
    intervals
}

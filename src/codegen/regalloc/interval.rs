use std::collections::HashMap;

use super::liveness;
use crate::codegen::mir::{BlockId, Instruction, Operand, Terminator, VReg, VirtualFunction};
use crate::codegen::register::Register;

#[derive(Debug)]
struct Range {
    start: usize,
    end: usize,
}

#[derive(Debug)]
pub(super) struct Interval {
    pub reg: VReg,
    ranges: Vec<Range>,
    /// 整个区间的读写次数，不计基本块边界的活跃标记。
    pub weight: usize,
    pub crosses_call: bool,
    pub abi_preference: Option<Register>,
    pub copy_partners: Vec<VReg>,
}

impl Interval {
    pub fn start(&self) -> usize {
        self.ranges[0].start
    }

    pub fn end(&self) -> usize {
        self.ranges.last().unwrap().end
    }

    pub fn intersects(&self, other: &Self) -> bool {
        let mut a = self.ranges.iter().peekable();
        let mut b = other.ranges.iter().peekable();
        while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
            if x.end < y.start {
                a.next();
            } else if y.end < x.start {
                b.next();
            } else {
                return true;
            }
        }
        false
    }

    fn merge_ranges(&mut self) {
        self.ranges.sort_unstable_by_key(|r| r.start);
        self.ranges.dedup_by(|next, prev| {
            if next.start > prev.end + 1 {
                return false;
            }
            prev.end = prev.end.max(next.end);
            true
        });
    }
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

fn interval_for(intervals: &mut HashMap<VReg, Interval>, reg: VReg) -> &mut Interval {
    intervals.entry(reg).or_insert(Interval {
        reg,
        ranges: Vec::new(),
        weight: 0,
        crosses_call: false,
        abi_preference: None,
        copy_partners: Vec::new(),
    })
}

fn record_copy_preference(intervals: &mut HashMap<VReg, Interval>, dst: VReg, src: Operand<VReg>) {
    if let Operand::Location(src) = src
        && dst != src
    {
        interval_for(intervals, dst).copy_partners.push(src);
        interval_for(intervals, src).copy_partners.push(dst);
    }
}

pub(super) fn build_intervals(function: &VirtualFunction) -> Vec<Interval> {
    let rpo = reverse_postorder(function);
    let liveness = liveness::analyze(function, &rpo);

    let mut intervals = HashMap::new();
    for (index, &reg) in function.params.iter().enumerate() {
        let interval = interval_for(&mut intervals, reg);
        interval.ranges.push(Range { start: 0, end: 0 });
        interval.weight += 1;
        interval.abi_preference = Register::ARGUMENT_REGISTERS.get(index).copied();
    }

    // 闭区间中奇数位置读、偶数位置写，终结指令也占两个位置。
    let mut start = 1;
    for id in rpo {
        let i = usize::from(id);
        let block = &function.blocks[i];
        let end = start + block.instructions.len() * 2 + 1;
        // 逆向扫描时记录每个未闭合活跃段的末端，遇到定义或块入口时闭合。
        let mut live: HashMap<_, _> = liveness[i].live_out.iter().map(|&reg| (reg, end)).collect();
        block.terminator.for_each_use(|reg| {
            live.entry(reg).or_insert(end - 1);
            let interval = interval_for(&mut intervals, reg);
            interval.weight += 1;
            if matches!(block.terminator, Terminator::Ret(_)) {
                interval.abi_preference.get_or_insert(Register::A0);
            }
        });

        for (index, inst) in block.instructions.iter().enumerate().rev() {
            let read = start + index * 2;
            inst.for_each_def(|reg| {
                let start = read + 1;
                let end = live.remove(&reg).unwrap();
                let interval = interval_for(&mut intervals, reg);
                interval.ranges.push(Range { start, end });
                interval.weight += 1;
            });
            match inst {
                Instruction::Copy { dst, src } => {
                    record_copy_preference(&mut intervals, *dst, *src);
                }
                Instruction::ParallelCopy(copies) => {
                    for &(dst, src) in copies {
                        record_copy_preference(&mut intervals, dst, src);
                    }
                }
                Instruction::Call { args, dst, .. } => {
                    // 此时已排除调用结果，还未加入仅用于本次传参的值。
                    for &reg in live.keys() {
                        interval_for(&mut intervals, reg).crosses_call = true;
                    }
                    // 定义处的偏好覆盖使用处的偏好。
                    if let Some(reg) = dst {
                        intervals.get_mut(reg).unwrap().abi_preference = Some(Register::A0);
                    }
                    for (arg, physical) in args.iter().zip(Register::ARGUMENT_REGISTERS) {
                        if let Operand::Location(reg) = arg {
                            interval_for(&mut intervals, *reg)
                                .abi_preference
                                .get_or_insert(physical);
                        }
                    }
                }
                _ => {}
            }
            inst.for_each_use(|reg| {
                live.entry(reg).or_insert(read);
                interval_for(&mut intervals, reg).weight += 1;
            });
        }
        for (reg, end) in live {
            interval_for(&mut intervals, reg)
                .ranges
                .push(Range { start, end });
        }
        start = end + 1;
    }
    let mut intervals: Vec<_> = intervals.into_values().collect();
    for interval in &mut intervals {
        interval.merge_ranges();
    }
    intervals.sort_unstable_by_key(|interval| (interval.start(), interval.reg.0));
    intervals
}

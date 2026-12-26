mod branch;
mod copy_prop;
mod pairs;
mod simplify_inst;

use std::collections::HashMap;

use super::mir::{Address, Condition, Instruction, Operand, Terminator, VReg, VirtualFunction};

struct Optimizer {
    function: VirtualFunction,
    /// 各个优化在改写指令时同步维护使用次数。
    uses: HashMap<VReg, usize>,
}

pub fn optimize(function: VirtualFunction) -> VirtualFunction {
    let mut opt = Optimizer {
        uses: count_uses(&function),
        function,
    };
    loop {
        let mut changed = false;
        changed |= opt.fuse_branches();
        changed |= opt.fold_pairs();
        changed |= opt.simplify_inst();
        changed |= opt.propagate_copies();
        if !changed {
            break;
        }
    }
    opt.function
}

fn count_uses(function: &VirtualFunction) -> HashMap<VReg, usize> {
    use Instruction::*;
    use Operand::Location;

    let mut uses = HashMap::new();
    let mut record = |&reg: &VReg| *uses.entry(reg).or_default() += 1;
    for block in &function.blocks {
        for inst in &block.instructions {
            match inst {
                Copy {
                    src: Location(src), ..
                }
                | Unary { src, .. } => record(src),
                Copy { .. } => {}
                Binary { lhs, rhs, .. } => {
                    record(lhs);
                    record(rhs);
                }
                BinaryImm { lhs, .. } => record(lhs),
                Load { addr, .. } | Store { addr, .. } => {
                    if let Address::BaseOffset { base, .. } = addr {
                        record(base);
                    }
                    if let Store { value, .. } = inst {
                        record(value);
                    }
                }
                ParallelCopy(copies) => {
                    for (_, src) in copies {
                        if let Location(reg) = src {
                            record(reg);
                        }
                    }
                }
                Call { args, .. } => {
                    for arg in args {
                        if let Location(reg) = arg {
                            record(reg);
                        }
                    }
                }
            }
        }
        match &block.terminator {
            Terminator::CondBr { condition, .. } => match condition {
                Condition::Zero(reg) | Condition::NonZero(reg) => record(reg),
                Condition::Compare { lhs, rhs, .. } => {
                    record(lhs);
                    record(rhs);
                }
            },
            Terminator::Ret(Some(Location(reg))) => record(reg),
            Terminator::Br(_) | Terminator::Ret(_) => {}
        }
    }
    uses
}

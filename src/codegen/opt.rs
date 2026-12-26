mod branch;
mod copy_prop;
mod pairs;
mod simplify_inst;

use std::collections::HashMap;

use super::mir::{VReg, VirtualFunction};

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
    let mut uses = HashMap::new();
    let mut record = |reg| *uses.entry(reg).or_default() += 1;
    for block in &function.blocks {
        for inst in &block.instructions {
            inst.for_each_use(&mut record);
        }
        block.terminator.for_each_use(&mut record);
    }
    uses
}

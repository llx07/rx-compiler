mod branch;
mod copy_prop;
mod dce;
mod pairs;
mod simplify_inst;

use std::collections::HashMap;

use super::mir::{VReg, VirtualFunction};

struct Optimizer {
    function: VirtualFunction,
    /// 每轮由死代码消除重建，后续优化改写指令时同步维护。
    uses: HashMap<VReg, usize>,
}

pub fn optimize(function: VirtualFunction) -> VirtualFunction {
    let mut opt = Optimizer {
        uses: HashMap::new(),
        function,
    };
    loop {
        opt.dce();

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

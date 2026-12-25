mod dce;
mod dom;
mod mem2reg;
mod simplify_cfg;
mod simplify_inst;
mod uce;

use crate::ir;

pub fn optimize(module: &mut ir::Module) {
    for function in &mut module.functions {
        if let Some(body) = &mut function.body {
            simplify_cfg::run(body);
            uce::run(body);
            mem2reg::run(body);

            loop {
                let mut changed = false;
                changed |= simplify_inst::run(body);
                changed |= simplify_cfg::run(body);
                changed |= uce::run(body);
                changed |= dce::run(body);
                if !changed {
                    break;
                }
            }
        }
    }
}

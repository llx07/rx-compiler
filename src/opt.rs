mod dom;
mod mem2reg;
mod simplify_inst;
mod uce;

use crate::ir;

pub fn optimize(module: &mut ir::Module) {
    for function in &mut module.functions {
        if let Some(body) = &mut function.body {
            uce::run(body);
            mem2reg::run(body);

            loop {
                let mut changed = false;
                changed |= simplify_inst::run(body);
                changed |= uce::run(body);
                if !changed {
                    break;
                }
            }
        }
    }
}

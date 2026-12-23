mod dom;
mod mem2reg;
mod simplify;
mod uce;

use crate::ir;

pub fn optimize(module: &mut ir::Module) {
    for function in &mut module.functions {
        if let Some(body) = &mut function.body {
            simplify::run(body);
            uce::run(body);
            mem2reg::run(body);
        }
    }
}

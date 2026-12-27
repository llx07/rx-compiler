mod dce;
mod dom;
mod inline;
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
        }
    }

    let inlined = inline::run(module);
    for function in &mut module.functions {
        if let Some(body) = &mut function.body {
            if inlined {
                simplify_cfg::run(body);
                uce::run(body);
            }
            // 提升保存引用的栈槽后，被引用的变量也可能满足提升条件。
            while mem2reg::run(body) {}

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

mod dce;
mod dom;
mod inline;
mod mem2reg;
mod simplify_cfg;
mod simplify_inst;
mod sroa;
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
            // 先消除保存引用的栈槽，再提升拆分产生的标量栈槽。
            loop {
                while mem2reg::run(body) {}
                if !sroa::run(body, &module.structs) {
                    break;
                }
            }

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

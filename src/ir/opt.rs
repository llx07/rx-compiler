mod aa;
mod dce;
mod div_pow2;
mod dom;
mod gvn;
mod inline;
mod licm;
mod loop_idiom;
mod loops;
mod mem2reg;
mod simplify_cfg;
mod simplify_inst;
mod sroa;
mod tail_recursion;
mod uce;

use crate::ir::{self, FunctionBody, Operand};

pub fn optimize(module: &mut ir::Module) {
    for function in &mut module.functions {
        if let Some(body) = &mut function.body {
            simplify_cfg::run(body);
            uce::run(body);
        }
    }

    let inlined = inline::run(module);
    let non_capturing = aa::non_capturing_functions(module);
    let runtime = |name| {
        let index = module
            .functions
            .iter()
            .position(|f| f.name == name)
            .expect("required runtime function must be declared");
        ir::FunctionId(index as u32)
    };
    // 内建类型先声明，首个匹配项是内建 Vec。
    let vec_struct = module
        .structs
        .iter()
        .position(|def| def.name == "__rx_vec")
        .expect("Vec must be declared");
    let runtime = loop_idiom::Runtime {
        memset: runtime("memset"),
        memmove: runtime("memmove"),
        vec_grow: runtime("__rx_vec_grow"),
        vec_new: runtime("__rx_vec_new_with_size"),
        vec_struct: ir::StructId(vec_struct as u32),
    };
    for (index, function) in module.functions.iter_mut().enumerate() {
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

            tail_recursion::run(body, ir::FunctionId(index as u32), &function.signature);

            loop {
                let mut changed = false;
                changed |= simplify_inst::run(body);
                changed |= div_pow2::run(body);
                changed |= simplify_cfg::run(body);
                changed |= uce::run(body);
                changed |= gvn::run(body);
                changed |= dce::run(body);
                changed |= licm::run(body, &non_capturing, &module.structs);
                // 等不变加载外提稳定后，再引入批量内存调用。
                if !changed {
                    changed |= loop_idiom::run(body, &runtime);
                }
                if !changed {
                    break;
                }
            }
        }
    }
}

fn apply_replacements(body: &mut FunctionBody, replacements: &[Option<Operand>]) -> bool {
    if replacements.iter().all(Option::is_none) {
        return false;
    }

    let replace = |operand: &mut Operand| replace_operand(operand, replacements);
    for block in &mut body.blocks {
        block
            .instructions
            .retain(|&id| replacements[usize::from(id)].is_none());
        for &id in &block.instructions {
            body.instructions[usize::from(id)]
                .kind
                .for_each_operand_mut(replace);
        }
        block
            .terminator
            .as_mut()
            .expect("block must have a terminator")
            .for_each_operand_mut(replace);
    }
    true
}

fn replace_operand(operand: &mut Operand, replacements: &[Option<Operand>]) {
    while let Operand::Instruction(id) = *operand
        && let Some(replacement) = replacements[usize::from(id)]
    {
        *operand = replacement;
    }
}

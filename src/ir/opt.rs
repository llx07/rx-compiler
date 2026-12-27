mod aa;
mod dce;
mod dom;
mod gvn;
mod inline;
mod licm;
mod loops;
mod mem2reg;
mod simplify_cfg;
mod simplify_inst;
mod sroa;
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
                changed |= gvn::run(body);
                changed |= dce::run(body);
                changed |= licm::run(body, &non_capturing, &module.structs);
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

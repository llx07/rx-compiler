use super::{
    dom::DomInfo,
    loops::{NaturalLoop, find_loops},
};
use crate::ir::{BinaryOp, Constant, FunctionBody, InstId, InstructionKind, Operand};

pub(super) fn run(body: &mut FunctionBody) -> bool {
    let dom = DomInfo::new(body);
    let mut changed = false;
    for loop_ in find_loops(body, &dom) {
        let mut variant = vec![false; body.instructions.len()];
        let invariants = collect_invariants(body, &loop_, &mut variant);
        if invariants.is_empty() {
            continue;
        }

        let block_count = body.blocks.len();
        let preheader = loop_.ensure_preheader(body, &dom);
        // 复用收集时的标记，只移动指令 ID，保留原有 SSA 引用。
        for &block in &loop_.blocks {
            body.blocks[usize::from(block)]
                .instructions
                .retain(|&id| variant[usize::from(id)]);
        }
        body.blocks[usize::from(preheader)]
            .instructions
            .extend(invariants);
        changed = true;

        // 新前置块可能属于外层循环，下一轮重新分析。
        if body.blocks.len() != block_count {
            break;
        }
    }
    changed
}

/// 按依赖顺序收集可以移到循环前置块的指令。
fn collect_invariants(
    body: &FunctionBody,
    loop_: &NaturalLoop,
    variant: &mut [bool],
) -> Vec<InstId> {
    for &block in &loop_.blocks {
        for &id in &body.blocks[usize::from(block)].instructions {
            variant[usize::from(id)] = true;
        }
    }

    let mut invariants = Vec::new();
    // 循环成员按支配树先序排列，普通指令的循环内定义先于使用被访问。
    for &block in &loop_.blocks {
        let mut must_execute = block == loop_.header;
        for &id in &body.blocks[usize::from(block)].instructions {
            let index = usize::from(id);
            let kind = &body.instructions[index].kind;
            // 调用可能不返回，之后的除余不能假定必定执行。
            if matches!(kind, InstructionKind::Call { .. }) {
                must_execute = false;
            }
            if !can_hoist(kind, must_execute) {
                continue;
            }

            let mut invariant = true;
            kind.for_each_operand(|operand| {
                if let Operand::Instruction(def) = operand {
                    invariant &= !variant[usize::from(def)];
                }
            });
            if invariant {
                variant[index] = false;
                invariants.push(id);
            }
        }
    }
    invariants
}

fn can_hoist(kind: &InstructionKind, must_execute: bool) -> bool {
    use BinaryOp::*;

    match kind {
        InstructionKind::Binary { op, rhs, .. } => match op {
            SDiv | SRem | UDiv | URem => {
                // 提前执行需排除除零和有符号最小值除以 -1。
                must_execute
                    || matches!(rhs, Operand::Constant(Constant::I32(n))
                    if *n != 0 && (*n != u32::MAX || matches!(op, UDiv | URem)))
            }
            _ => true,
        },
        InstructionKind::ICmp { .. } | InstructionKind::ZExt { .. } => true,
        // 不提升常量 gep
        InstructionKind::GetElementPtr { indices, .. } => indices
            .iter()
            .any(|index| !matches!(index, Operand::Constant(_))),
        _ => false,
    }
}

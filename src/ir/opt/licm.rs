use super::{
    aa::AliasInfo,
    dom::DomInfo,
    loops::{NaturalLoop, find_loops},
};
use crate::ir::{
    BinaryOp, Constant, FunctionBody, FunctionId, InstId, InstructionKind, IrTy, Operand, StructDef,
};

pub(super) fn run(
    body: &mut FunctionBody,
    non_capturing: &[FunctionId],
    structs: &[StructDef],
) -> bool {
    let dom = DomInfo::new(body);
    let loops = find_loops(body, &dom);
    if loops.is_empty() {
        return false;
    }
    let aa = AliasInfo::new(body, non_capturing);
    let mut changed = false;
    for loop_ in loops {
        let mut variant = vec![false; body.instructions.len()];
        let invariants = collect_invariants(body, &loop_, structs, &aa, &mut variant);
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
    structs: &[StructDef],
    aa: &AliasInfo,
    variant: &mut [bool],
) -> Vec<InstId> {
    let mut stores = Vec::new();
    let mut has_call = false;
    for &block in &loop_.blocks {
        for &id in &body.blocks[usize::from(block)].instructions {
            variant[usize::from(id)] = true;
            match body.instructions[usize::from(id)].kind {
                InstructionKind::Store { ptr, .. } => stores.push(ptr),
                InstructionKind::Call { .. } => has_call = true,
                _ => {}
            }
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
            if let InstructionKind::Load { ty, ptr } = kind {
                // 1. 不能有 call
                // 2. 不能是聚合类型
                // 3. 必须被证明没有重名
                // 4. 必须能够安全提前
                if has_call
                    || ty.is_aggregate()
                    || stores.iter().any(|&store| aa.may_alias(body, *ptr, store))
                    || (!must_execute && !is_safe_load(body, structs, *ptr, ty))
                {
                    continue;
                }
                // 仅在读取可外提且基址不变时，连同直接依赖的常量 GEP 一起移动。
                if let Operand::Instruction(addr) = *ptr
                    && variant[usize::from(addr)]
                    && let InstructionKind::GetElementPtr {
                        ptr: base, indices, ..
                    } = &body.instructions[usize::from(addr)].kind
                    && indices.iter().all(|i| matches!(i, Operand::Constant(_)))
                    && !matches!(base, Operand::Instruction(id) if variant[usize::from(*id)])
                {
                    variant[usize::from(addr)] = false;
                    invariants.push(addr);
                }
            } else if !can_hoist(kind, must_execute) {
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

// 零次迭代时也可读取有效栈槽，只需证明访问范围和类型匹配。
fn is_safe_load(body: &FunctionBody, structs: &[StructDef], ptr: Operand, ty: &IrTy) -> bool {
    use Constant::I32;
    use InstructionKind::{Alloca, GetElementPtr};
    use Operand::{Constant as Const, Instruction};

    let Instruction(id) = ptr else { return false };
    match &body.instructions[usize::from(id)].kind {
        Alloca { ty: allocated } => allocated == ty,
        GetElementPtr {
            source_ty,
            ptr: Instruction(base),
            indices,
        } => {
            let [Const(I32(0)), Const(I32(index))] = indices.as_slice() else {
                return false;
            };
            if !matches!(&body.instructions[usize::from(*base)].kind, Alloca { ty } if ty == source_ty)
            {
                return false;
            }
            match source_ty {
                IrTy::Array { element, len } => index < len && element.as_ref() == ty,
                IrTy::Struct(id) => {
                    structs[u32::from(*id) as usize]
                        .fields
                        .as_ref()
                        .and_then(|fields| fields.get(*index as usize))
                        == Some(ty)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

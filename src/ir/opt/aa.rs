use crate::ir::{FunctionBody, FunctionId, InstId, InstructionKind, Module, Operand, Terminator};

/// 这些运行时函数不保留传入的地址，但仍会写入所指向的对象。
pub(super) fn non_capturing_functions(module: &Module) -> Vec<FunctionId> {
    module
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f.body.is_none()
                && matches!(
                    f.name.as_str(),
                    "__rx_vec_grow" | "__rx_vec_new_with_size" | "__rx_vec_remove"
                )
        })
        .map(|(index, _)| FunctionId(index as u32))
        .collect()
}

/// 只沿 GEP 追溯栈对象，读取出的指针不继承保存它的地址来源。
pub(super) fn underlying_alloca(body: &FunctionBody, mut ptr: Operand) -> Option<InstId> {
    while let Operand::Instruction(id) = ptr {
        match &body.instructions[usize::from(id)].kind {
            InstructionKind::Alloca { .. } => return Some(id),
            InstructionKind::GetElementPtr { ptr: base, .. } => ptr = *base,
            _ => break,
        }
    }
    None
}

pub(super) struct AliasInfo {
    escaped: Vec<bool>,
}

impl AliasInfo {
    pub(super) fn new(body: &FunctionBody, non_capturing: &[FunctionId]) -> Self {
        let mut escaped = vec![false; body.instructions.len()];
        let mut escape = |value| {
            if let Some(root) = underlying_alloca(body, value) {
                escaped[usize::from(root)] = true;
            }
        };

        for block in &body.blocks {
            for &id in &block.instructions {
                let kind = &body.instructions[usize::from(id)].kind;
                match kind {
                    InstructionKind::Store { value, .. } => escape(*value),
                    InstructionKind::Call { function, .. } if non_capturing.contains(function) => {}
                    // 不追踪 Phi 合并后的指针，保守标记所有输入来源。
                    InstructionKind::Phi { .. } | InstructionKind::Call { .. } => {
                        kind.for_each_operand(&mut escape);
                    }
                    _ => {}
                }
            }
            if let Some(Terminator::Ret(value)) = block.terminator {
                escape(value);
            }
        }
        Self { escaped }
    }

    /// 同一栈对象的字段可能重叠，未知来源只能排除未逃逸的栈对象。
    pub(super) fn may_alias(&self, body: &FunctionBody, lhs: Operand, rhs: Operand) -> bool {
        match (underlying_alloca(body, lhs), underlying_alloca(body, rhs)) {
            (Some(a), Some(b)) => a == b,
            (Some(root), None) | (None, Some(root)) => self.escaped[usize::from(root)],
            (None, None) => true,
        }
    }
}

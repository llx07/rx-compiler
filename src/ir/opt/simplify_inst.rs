use std::cmp::Ordering;

use crate::ir::{
    BinaryOp, BlockId,
    Constant::{self, I1, I32},
    FunctionBody, Instruction, InstructionKind, IntPredicate, IrTy, Operand,
    Operand::Constant as Const,
};

enum Simplification {
    Replace(Operand),
    Rewrite(InstructionKind),
}

const RULES: &[fn(&Instruction) -> Option<Simplification>] = &[
    fold_constants,
    simplify_same_operands,
    simplify_identity,
    simplify_absorption,
    reduce_strength,
];

pub(super) fn run(body: &mut FunctionBody) -> bool {
    // 指令表保留旧 InstId，只化简仍挂在基本块中的指令。
    let mut active = vec![false; body.instructions.len()];
    for block in &body.blocks {
        for &id in &block.instructions {
            active[usize::from(id)] = true;
        }
    }

    let mut changed = false;
    let mut replacements = vec![None; body.instructions.len()];
    for (index, instruction) in body.instructions.iter_mut().enumerate() {
        if !active[index] {
            continue;
        }
        instruction.kind.for_each_operand_mut(|operand| {
            replace_operand(operand, &replacements);
        });

        let simplification = match &instruction.kind {
            InstructionKind::Phi { incoming, .. } => simplify_phi(index, incoming),
            _ => RULES.iter().find_map(|rule| rule(instruction)),
        };
        match simplification {
            Some(Simplification::Replace(value)) => replacements[index] = Some(value),
            Some(Simplification::Rewrite(kind)) => instruction.kind = kind,
            None => continue,
        }
        changed = true;
    }

    if !changed {
        return false;
    }

    let instructions: &mut Vec<Instruction> = &mut body.instructions;
    for block in &mut body.blocks {
        block
            .instructions
            .retain(|&id| replacements[usize::from(id)].is_none());
        for &id in &block.instructions {
            instructions[usize::from(id)]
                .kind
                .for_each_operand_mut(|operand| replace_operand(operand, &replacements));
        }

        block
            .terminator
            .as_mut()
            .expect("block must have a terminator")
            .for_each_operand_mut(|value| replace_operand(value, &replacements));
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

fn simplify_phi(index: usize, incoming: &[(BlockId, Operand)]) -> Option<Simplification> {
    let mut values = incoming
        .iter()
        .map(|&(_, value)| value)
        .filter(|&value| !matches!(value, Operand::Instruction(id) if usize::from(id) == index));
    let first = values.next()?;
    values
        .all(|value| value == first)
        .then_some(Simplification::Replace(first))
}

fn simplify_same_operands(instruction: &Instruction) -> Option<Simplification> {
    use BinaryOp::*;

    match instruction.kind {
        InstructionKind::Binary { op, lhs, rhs } if lhs == rhs => {
            match (op, instruction.result_ty()) {
                (Sub | Xor | SRem | URem, Some(IrTy::I32)) => Some(Operand::const_i32(0)),
                (SDiv | UDiv, Some(IrTy::I32)) => Some(Operand::const_i32(1)),
                (Xor, Some(IrTy::I1)) => Some(Operand::const_i1(false)),
                (And | Or, Some(IrTy::I1 | IrTy::I32)) => Some(lhs),
                _ => None,
            }
        }
        InstructionKind::ICmp {
            predicate,
            lhs,
            rhs,
        } if lhs == rhs => Some(Operand::const_i1(evaluate_predicate(
            predicate,
            Ordering::Equal,
        ))),
        _ => None,
    }
    .map(Simplification::Replace)
}

fn simplify_identity(instruction: &Instruction) -> Option<Simplification> {
    use BinaryOp::*;

    apply_binary_rule(instruction, |op, lhs, rhs| match (op, rhs) {
        (Add | Sub | Shl | AShr | LShr | Or | Xor, Const(I32(0)))
        | (Mul | SDiv | UDiv, Const(I32(1)))
        | (And, Const(I32(u32::MAX) | I1(true)))
        | (Or | Xor, Const(I1(false))) => Some(lhs),
        _ => None,
    })
    .map(Simplification::Replace)
}

fn simplify_absorption(instruction: &Instruction) -> Option<Simplification> {
    use BinaryOp::*;

    apply_binary_rule(instruction, |op, lhs, rhs| match (op, lhs, rhs) {
        (Mul | And, _, Const(I32(0)))
        | (Or, _, Const(I32(u32::MAX) | I1(true)))
        | (And, _, Const(I1(false))) => Some(rhs),
        (Shl | AShr | LShr, Const(I32(0)), _) | (AShr, Const(I32(u32::MAX)), _) => Some(lhs),
        // 规范排除了除数为零和 i32::MIN % -1。
        (SDiv | UDiv | SRem | URem, Const(I32(0)), _) => Some(lhs),
        (SRem | URem, _, Const(I32(1))) | (SRem, _, Const(I32(u32::MAX))) => {
            Some(Operand::const_i32(0))
        }
        _ => None,
    })
    .map(Simplification::Replace)
}

fn fold_constants(instruction: &Instruction) -> Option<Simplification> {
    let value = match instruction.kind {
        InstructionKind::Binary {
            op,
            lhs: Const(I32(lhs)),
            rhs: Const(I32(rhs)),
        } => Operand::const_i32(fold_i32(op, lhs, rhs)?),
        InstructionKind::Binary {
            op,
            lhs: Const(I1(lhs)),
            rhs: Const(I1(rhs)),
        } => Operand::const_i1(fold_i1(op, lhs, rhs)?),
        InstructionKind::ICmp {
            predicate,
            lhs: Const(lhs),
            rhs: Const(rhs),
        } => Operand::const_i1(fold_icmp(predicate, lhs, rhs)?),
        InstructionKind::ZExt {
            value: Const(I1(value)),
            to: IrTy::I32,
        } => Operand::const_i32(u32::from(value)),
        _ => return None,
    };
    Some(Simplification::Replace(value))
}

fn fold_i32(op: BinaryOp, lhs: u32, rhs: u32) -> Option<u32> {
    use BinaryOp::*;

    let value = match op {
        Add => lhs.wrapping_add(rhs),
        Sub => lhs.wrapping_sub(rhs),
        Mul => lhs.wrapping_mul(rhs),
        SDiv => (lhs as i32).checked_div(rhs as i32)? as u32,
        UDiv => lhs.checked_div(rhs)?,
        SRem => (lhs as i32).checked_rem(rhs as i32)? as u32,
        URem => lhs.checked_rem(rhs)?,
        And => lhs & rhs,
        Or => lhs | rhs,
        Xor => lhs ^ rhs,
        Shl => lhs.checked_shl(rhs)?,
        AShr => (lhs as i32).checked_shr(rhs)? as u32,
        LShr => lhs.checked_shr(rhs)?,
    };
    Some(value)
}

fn fold_i1(op: BinaryOp, lhs: bool, rhs: bool) -> Option<bool> {
    match op {
        BinaryOp::And => Some(lhs & rhs),
        BinaryOp::Or => Some(lhs | rhs),
        BinaryOp::Xor => Some(lhs ^ rhs),
        _ => None,
    }
}

fn fold_icmp(predicate: IntPredicate, lhs: Constant, rhs: Constant) -> Option<bool> {
    use IntPredicate::*;

    let signed = matches!(predicate, Slt | Sle | Sgt | Sge);
    let order = match (lhs, rhs) {
        (I32(lhs), I32(rhs)) if signed => (lhs as i32).cmp(&(rhs as i32)),
        (I32(lhs), I32(rhs)) => lhs.cmp(&rhs),
        // i1 的 true 按有符号解释为 -1。
        (I1(lhs), I1(rhs)) if signed => rhs.cmp(&lhs),
        (I1(lhs), I1(rhs)) => lhs.cmp(&rhs),
        _ => return None,
    };
    Some(evaluate_predicate(predicate, order))
}

fn evaluate_predicate(predicate: IntPredicate, order: Ordering) -> bool {
    use IntPredicate::*;

    match predicate {
        Eq => order.is_eq(),
        Ne => order.is_ne(),
        Slt | Ult => order.is_lt(),
        Sle | Ule => order.is_le(),
        Sgt | Ugt => order.is_gt(),
        Sge | Uge => order.is_ge(),
    }
}

fn reduce_strength(instruction: &Instruction) -> Option<Simplification> {
    use BinaryOp::*;

    apply_binary_rule(instruction, |op, lhs, rhs| {
        let Const(I32(value)) = rhs else {
            return None;
        };
        let power_of_two = value.is_power_of_two();
        let (op, lhs, rhs) = match op {
            Mul | SDiv if value == u32::MAX => (Sub, Operand::const_i32(0), lhs),
            Mul if power_of_two => (Shl, lhs, Operand::const_i32(value.trailing_zeros())),
            UDiv if power_of_two => (LShr, lhs, Operand::const_i32(value.trailing_zeros())),
            URem if power_of_two => (And, lhs, Operand::const_i32(value - 1)),
            _ => return None,
        };
        Some(Simplification::Rewrite(InstructionKind::Binary {
            op,
            lhs,
            rhs,
        }))
    })
}

fn apply_binary_rule<T>(
    instruction: &Instruction,
    rule: impl Fn(BinaryOp, Operand, Operand) -> Option<T>,
) -> Option<T> {
    use BinaryOp::*;

    let InstructionKind::Binary { op, lhs, rhs } = instruction.kind else {
        return None;
    };

    rule(op, lhs, rhs).or_else(|| match op {
        Add | Mul | And | Or | Xor => rule(op, rhs, lhs),
        _ => None,
    })
}

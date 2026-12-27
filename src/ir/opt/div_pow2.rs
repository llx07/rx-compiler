use crate::ir::{
    BinaryOp::*, Constant, FunctionBody, InstId, Instruction, InstructionKind::Binary, IrTy,
    Operand,
};

pub(super) fn run(body: &mut FunctionBody) -> bool {
    let mut changed = false;
    for block in &mut body.blocks {
        // 倒序插入中间指令，保留原指令的编号作为最终结果。
        for index in (0..block.instructions.len()).rev() {
            let id = usize::from(block.instructions[index]);
            let Binary {
                op: op @ (SDiv | SRem | UDiv | URem),
                lhs: x,
                rhs: Operand::Constant(Constant::I32(bits)),
            } = body.instructions[id].kind
            else {
                continue;
            };
            let d = if matches!(op, SDiv | SRem) {
                (bits as i32).unsigned_abs()
            } else {
                bits
            };
            if d == 1 || !d.is_power_of_two() {
                continue;
            }
            changed = true;
            let k = d.trailing_zeros();
            let shift = Operand::const_i32(k);
            let mask = Operand::const_i32(d - 1);
            if matches!(op, UDiv | URem) { // 无符号的情况
                let (op, rhs) = if op == UDiv {
                    (LShr, shift)
                } else {
                    (And, mask)
                };
                body.instructions[id].kind = Binary { op, lhs: x, rhs };
                continue;
            }

            let start = body.instructions.len();
            let mut emit = |op, lhs, rhs| {
                let id = InstId(body.instructions.len() as u32);
                body.instructions.push(Instruction {
                    kind: Binary { op, lhs, rhs },
                    result_ty: Some(IrTy::I32),
                });
                Operand::Instruction(id)
            };

            // 算术右移向下取整。令 b = bias = x < 0 ? 2^k - 1 : 0，
            // 则 x / 2^k = (x + bias) >> k，结果向零截断。
            let sign = if k == 1 {
                x
            } else {
                emit(AShr, x, Operand::const_i32(31))
            };
            let bias = emit(LShr, sign, Operand::const_i32(32 - k));
            let sum = emit(Add, x, bias);
            let (op, lhs, rhs) = if op == SRem {
                // 余数与除数的符号无关。
                // r = x - ((x + b) >> k) * 2^k
                //   = x - ((x + b) - ((x + b) & (2^k - 1)))
                //   = ((x + b) & (2^k - 1)) - b
                (Sub, emit(And, sum, mask), bias)
            } else if (bits as i32) < 0 {
                (Sub, Operand::const_i32(0), emit(AShr, sum, shift))
            } else {
                (AShr, sum, shift)
            };
            body.instructions[id].kind = Binary { op, lhs, rhs };
            block.instructions.splice(
                index..index,
                (start..body.instructions.len()).map(|i| InstId(i as u32)),
            );
        }
    }
    changed
}

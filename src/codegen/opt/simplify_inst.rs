use super::Optimizer;
use crate::codegen::mir::{BinaryImmOp::*, Instruction, Operand};

impl Optimizer {
    pub(super) fn simplify_inst(&mut self) -> bool {
        let mut changed = false;
        for block in &mut self.function.blocks {
            for inst in &mut block.instructions {
                let Instruction::BinaryImm { op, dst, lhs, imm } = *inst else {
                    continue;
                };
                if matches!(
                    (op, imm),
                    (Addi | Ori | Xori | Slli | Srli | Srai, 0) | (Andi, -1)
                ) {
                    *inst = Instruction::Copy {
                        dst,
                        src: Operand::Location(lhs),
                    };
                    changed = true;
                }
            }
        }
        changed
    }
}

use super::Optimizer;
use crate::codegen::mir::{BinaryOp, BranchOp, Condition, Instruction, Terminator, UnaryOp};

impl Optimizer {
    pub(super) fn fuse_branches(&mut self) -> bool {
        let mut changed = false;
        for block in &mut self.function.blocks {
            let Terminator::CondBr {
                condition,
                then_block,
                else_block,
            } = &mut block.terminator
            else {
                continue;
            };
            let Condition::NonZero(reg) = *condition else {
                continue;
            };
            if self.uses[&reg] != 1 {
                continue;
            }
            *condition = match block.instructions.last() {
                Some(Instruction::Unary { op, dst, src }) if *dst == reg => {
                    match op {
                        UnaryOp::Seqz => std::mem::swap(then_block, else_block),
                        UnaryOp::Snez => {}
                    }
                    Condition::NonZero(*src)
                }
                Some(Instruction::Binary { op, dst, lhs, rhs }) if *dst == reg => {
                    let op = match op {
                        BinaryOp::Slt => BranchOp::Lt,
                        BinaryOp::Sltu => BranchOp::Ltu,
                        BinaryOp::Xor => BranchOp::Ne,
                        _ => continue,
                    };
                    Condition::Compare {
                        op,
                        lhs: *lhs,
                        rhs: *rhs,
                    }
                }
                _ => continue,
            };
            block.instructions.pop();
            // 源操作数改由分支使用，只有原结果的使用次数归零。
            self.uses.remove(&reg);
            changed = true;
        }
        changed
    }
}

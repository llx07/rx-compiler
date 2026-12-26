use std::collections::HashMap;

use super::Optimizer;
use crate::codegen::mir::{
    Address, Condition, Instruction::*, Operand::Location, Terminator, VReg,
};

type CopyMap = HashMap<VReg, VReg>;

impl Optimizer {
    pub(super) fn propagate_copies(&mut self) -> bool {
        let mut changed = false;
        let mut replace = |reg: &mut VReg, copies: &CopyMap| {
            let Some(&src) = copies.get(reg) else {
                return;
            };
            let count = self.uses.get_mut(reg).unwrap();
            *count -= 1;
            if *count == 0 {
                self.uses.remove(reg);
            }
            *self.uses.entry(src).or_default() += 1;
            *reg = src;
            changed = true;
        };

        for block in &mut self.function.blocks {
            let mut copies = CopyMap::new();
            for inst in &mut block.instructions {
                match inst {
                    Copy {
                        dst,
                        src: Location(src),
                    } => {
                        replace(src, &copies);
                        if dst != src {
                            copies.insert(*dst, *src);
                        }
                    }
                    Copy { .. } => {}
                    Unary { src, .. } => replace(src, &copies),
                    Binary { lhs, rhs, .. } => {
                        replace(lhs, &copies);
                        replace(rhs, &copies);
                    }
                    BinaryImm { lhs, .. } => replace(lhs, &copies),
                    Load { addr, .. } | Store { addr, .. } => {
                        if let Address::BaseOffset { base, .. } = addr {
                            replace(base, &copies);
                        }
                        if let Store { value, .. } = inst {
                            replace(value, &copies);
                        }
                    }
                    ParallelCopy(pairs) => {
                        // 并行复制先读取全部源，再改写 phi 对应的寄存器。
                        for (_, src) in pairs {
                            if let Location(reg) = src {
                                replace(reg, &copies);
                            }
                        }
                        copies.clear();
                    }
                    Call { args, .. } => {
                        for arg in args {
                            if let Location(reg) = arg {
                                replace(reg, &copies);
                            }
                        }
                    }
                }
            }
            match &mut block.terminator {
                Terminator::CondBr { condition, .. } => match condition {
                    Condition::Zero(reg) | Condition::NonZero(reg) => replace(reg, &copies),
                    Condition::Compare { lhs, rhs, .. } => {
                        replace(lhs, &copies);
                        replace(rhs, &copies);
                    }
                },
                Terminator::Ret(Some(Location(reg))) => replace(reg, &copies),
                Terminator::Br(_) | Terminator::Ret(_) => {}
            }
        }
        changed
    }
}

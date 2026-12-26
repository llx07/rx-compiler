use super::Optimizer;
use crate::codegen::mir::{
    Address,
    BinaryImmOp::{Addi, Slli},
    BinaryOp::Mul,
    Instruction,
    Instruction::*,
    Operand, VReg,
};

type Inst = Instruction<VReg>;

impl Optimizer {
    pub(super) fn fold_pairs(&mut self) -> bool {
        let mut changed = false;
        for index in 0..self.function.blocks.len() {
            let instructions = std::mem::take(&mut self.function.blocks[index].instructions);
            let mut out = Vec::with_capacity(instructions.len());
            for next in instructions {
                if let Some(prev) = out.last_mut()
                    && let Some(folded) = self
                        .fold_addi_memory(prev, &next)
                        .or_else(|| self.fold_stack_memory(prev, &next))
                        .or_else(|| self.fold_addi_pair(prev, &next))
                        .or_else(|| self.fold_copy_memory(prev, &next))
                        .or_else(|| self.fold_mul(prev, &next))
                {
                    *prev = folded;
                    changed = true;
                } else {
                    out.push(next);
                }
            }
            self.function.blocks[index].instructions = out;
        }
        changed
    }

    fn fold_addi_memory(&mut self, prev: &Inst, next: &Inst) -> Option<Inst> {
        let (dst, base, imm) = addi(prev)?;
        let offset = self.memory_offset(next, dst)? + imm;
        if !(-2048..=2047).contains(&offset) {
            return None;
        }
        let folded = with_address(next, Address::BaseOffset { base, offset })?;
        self.uses.remove(&dst);
        Some(folded)
    }

    fn fold_stack_memory(&mut self, prev: &Inst, next: &Inst) -> Option<Inst> {
        let Copy {
            dst,
            src: Operand::StackAddr(mut stack),
        } = *prev
        else {
            return None;
        };
        stack.offset = stack.offset.wrapping_add(self.memory_offset(next, dst)?);
        let folded = with_address(next, Address::Stack(stack))?;
        self.uses.remove(&dst);
        Some(folded)
    }

    fn fold_addi_pair(&mut self, prev: &Inst, next: &Inst) -> Option<Inst> {
        let (tmp, lhs, first) = addi(prev)?;
        let (dst, base, second) = addi(next)?;
        let imm = first + second;
        if base != tmp || self.uses.get(&tmp) != Some(&1) || !(-2048..=2047).contains(&imm) {
            return None;
        }
        self.uses.remove(&tmp);
        Some(BinaryImm {
            op: Addi,
            dst,
            lhs,
            imm,
        })
    }

    fn fold_copy_memory(&mut self, prev: &Inst, next: &Inst) -> Option<Inst> {
        let Copy {
            dst,
            src: Operand::Location(base),
        } = *prev
        else {
            return None;
        };
        let offset = self.memory_offset(next, dst)?;
        let folded = with_address(next, Address::BaseOffset { base, offset })?;
        self.uses.remove(&dst);
        Some(folded)
    }

    fn fold_mul(&mut self, prev: &Inst, next: &Inst) -> Option<Inst> {
        let Copy {
            dst: tmp,
            src: Operand::Imm(value),
        } = *prev
        else {
            return None;
        };
        let Binary {
            op: Mul,
            dst,
            lhs,
            rhs,
        } = *next
        else {
            return None;
        };
        if self.uses.get(&tmp) != Some(&1) {
            return None;
        }
        let x = if rhs == tmp {
            lhs
        } else if lhs == tmp {
            rhs
        } else {
            return None;
        };
        let folded = match value as u32 {
            0 => {
                // 乘零后不再读取另一个乘数。
                let uses = self.uses.get_mut(&x)?;
                *uses -= 1;
                if *uses == 0 {
                    self.uses.remove(&x);
                }
                Copy {
                    dst,
                    src: Operand::Imm(0),
                }
            }
            1 => Copy {
                dst,
                src: Operand::Location(x),
            },
            n if n.is_power_of_two() => BinaryImm {
                op: Slli,
                dst,
                lhs: x,
                imm: n.trailing_zeros() as i32,
            },
            _ => return None,
        };
        self.uses.remove(&tmp);
        Some(folded)
    }

    fn memory_offset(&self, inst: &Inst, reg: VReg) -> Option<i32> {
        let (Load { addr, .. } | Store { addr, .. }) = *inst else {
            return None;
        };
        match addr {
            Address::BaseOffset { base, offset }
                if base == reg && self.uses.get(&reg) == Some(&1) =>
            {
                Some(offset)
            }
            _ => None,
        }
    }
}

fn addi(inst: &Inst) -> Option<(VReg, VReg, i32)> {
    match *inst {
        BinaryImm {
            op: Addi,
            dst,
            lhs,
            imm,
        } => Some((dst, lhs, imm)),
        _ => None,
    }
}

fn with_address(inst: &Inst, addr: Address<VReg>) -> Option<Inst> {
    match *inst {
        Load { kind, dst, .. } => Some(Load { kind, dst, addr }),
        Store { kind, value, .. } => Some(Store { kind, value, addr }),
        _ => None,
    }
}

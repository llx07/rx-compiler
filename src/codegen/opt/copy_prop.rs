use std::collections::HashMap;

use super::Optimizer;
use crate::codegen::mir::{Instruction, Operand::Location, VReg};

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
                inst.for_each_use_mut(|reg| replace(reg, &copies));
                match inst {
                    Instruction::Copy {
                        dst,
                        src: Location(src),
                    } if dst != src => {
                        copies.insert(*dst, *src);
                    }
                    // 并行复制的所有源都使用写入前的映射。
                    Instruction::ParallelCopy(_) => copies.clear(),
                    _ => {}
                }
            }
            block
                .terminator
                .for_each_use_mut(|reg| replace(reg, &copies));
        }
        changed
    }
}

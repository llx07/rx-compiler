use std::collections::HashMap;

use super::Optimizer;
use crate::codegen::mir::{Instruction::*, Operand::Location, VReg};

impl Optimizer {
    pub(super) fn dce(&mut self) {
        self.uses.clear();
        let mut dependencies: HashMap<VReg, Vec<VReg>> = HashMap::new();
        let mut worklist = Vec::new();
        let mut mark = |reg, worklist: &mut Vec<VReg>| {
            // 每次读取都计数，但只在首次标记时展开依赖。
            let count = self.uses.entry(reg).or_default();
            *count += 1;
            if *count == 1 {
                worklist.push(reg);
            }
        };

        for block in &self.function.blocks {
            for inst in &block.instructions {
                match inst {
                    Copy { dst, .. }
                    | Unary { dst, .. }
                    | Binary { dst, .. }
                    | BinaryImm { dst, .. }
                    | Load { dst, .. } => {
                        inst.for_each_use(|src| dependencies.entry(*dst).or_default().push(src));
                    }
                    ParallelCopy(copies) => {
                        // 同一 φ 结果的依赖来自所有前驱边，每个复制对独立处理。
                        for &(dst, src) in copies {
                            if let Location(src) = src {
                                dependencies.entry(dst).or_default().push(src);
                            }
                        }
                    }
                    Store { .. } | Call { .. } => inst.for_each_use(|reg| mark(reg, &mut worklist)),
                }
            }
            block
                .terminator
                .for_each_use(|reg| mark(reg, &mut worklist));
        }

        while let Some(reg) = worklist.pop() {
            if let Some(sources) = dependencies.get(&reg) {
                sources.iter().for_each(|&src| mark(src, &mut worklist));
            }
        }

        for block in &mut self.function.blocks {
            block.instructions.retain_mut(|inst| match inst {
                Copy { dst, .. }
                | Unary { dst, .. }
                | Binary { dst, .. }
                | BinaryImm { dst, .. }
                | Load { dst, .. } => self.uses.contains_key(dst),
                ParallelCopy(copies) => {
                    copies.retain(|(dst, _)| self.uses.contains_key(dst));
                    !copies.is_empty()
                }
                Call { dst, .. } => {
                    *dst = dst.filter(|reg| self.uses.contains_key(reg));
                    true
                }
                Store { .. } => true,
            });
        }
    }
}

use super::{Address, BlockId, Condition, Instruction, Operand::Location, Terminator};

impl<L: Copy> Instruction<L> {
    /// 按出现次数访问读取的位置，跳过立即数和栈地址。
    pub fn for_each_use(&self, mut f: impl FnMut(L)) {
        match self {
            Self::Copy {
                src: Location(src), ..
            }
            | Self::Unary { src, .. } => f(*src),
            Self::Copy { .. } => {}
            Self::Binary { lhs, rhs, .. } => {
                f(*lhs);
                f(*rhs);
            }
            Self::BinaryImm { lhs, .. } => f(*lhs),
            Self::Load { addr, .. } | Self::Store { addr, .. } => {
                if let Address::BaseOffset { base, .. } = addr {
                    f(*base);
                }
                if let Self::Store { value, .. } = self {
                    f(*value);
                }
            }
            Self::ParallelCopy(copies) => {
                for (_, src) in copies {
                    if let Location(reg) = src {
                        f(*reg);
                    }
                }
            }
            Self::Call { args, .. } => {
                for arg in args {
                    if let Location(reg) = arg {
                        f(*reg);
                    }
                }
            }
        }
    }

    pub fn for_each_use_mut(&mut self, mut f: impl FnMut(&mut L)) {
        match self {
            Self::Copy {
                src: Location(src), ..
            }
            | Self::Unary { src, .. } => f(src),
            Self::Copy { .. } => {}
            Self::Binary { lhs, rhs, .. } => {
                f(lhs);
                f(rhs);
            }
            Self::BinaryImm { lhs, .. } => f(lhs),
            Self::Load { addr, .. } | Self::Store { addr, .. } => {
                if let Address::BaseOffset { base, .. } = addr {
                    f(base);
                }
                if let Self::Store { value, .. } = self {
                    f(value);
                }
            }
            Self::ParallelCopy(copies) => {
                for (_, src) in copies {
                    if let Location(reg) = src {
                        f(reg);
                    }
                }
            }
            Self::Call { args, .. } => {
                for arg in args {
                    if let Location(reg) = arg {
                        f(reg);
                    }
                }
            }
        }
    }

    /// 只访问显式写入的位置，调用约定隐含的寄存器破坏由调用方处理。
    pub fn for_each_def(&self, mut f: impl FnMut(L)) {
        match self {
            Self::Copy { dst, .. }
            | Self::Unary { dst, .. }
            | Self::Binary { dst, .. }
            | Self::BinaryImm { dst, .. }
            | Self::Load { dst, .. }
            | Self::Call { dst: Some(dst), .. } => f(*dst),
            Self::ParallelCopy(copies) => {
                for &(dst, _) in copies {
                    f(dst);
                }
            }
            Self::Store { .. } | Self::Call { dst: None, .. } => {}
        }
    }
}

impl<L> Terminator<L> {
    /// 条件分支先访问 else 再访问 then，保留指向同一基本块的重复边。
    pub fn for_each_successor(&self, mut f: impl FnMut(BlockId)) {
        match *self {
            Self::Br(target) => f(target),
            Self::CondBr {
                then_block,
                else_block,
                ..
            } => {
                f(else_block);
                f(then_block);
            }
            Self::Ret(_) => {}
        }
    }
}

impl<L: Copy> Terminator<L> {
    pub fn for_each_use(&self, mut f: impl FnMut(L)) {
        match self {
            Self::CondBr { condition, .. } => match condition {
                Condition::Zero(reg) | Condition::NonZero(reg) => f(*reg),
                Condition::Compare { lhs, rhs, .. } => {
                    f(*lhs);
                    f(*rhs);
                }
            },
            Self::Ret(Some(Location(reg))) => f(*reg),
            Self::Br(_) | Self::Ret(_) => {}
        }
    }

    pub fn for_each_use_mut(&mut self, mut f: impl FnMut(&mut L)) {
        match self {
            Self::CondBr { condition, .. } => match condition {
                Condition::Zero(reg) | Condition::NonZero(reg) => f(reg),
                Condition::Compare { lhs, rhs, .. } => {
                    f(lhs);
                    f(rhs);
                }
            },
            Self::Ret(Some(Location(reg))) => f(reg),
            Self::Br(_) | Self::Ret(_) => {}
        }
    }
}

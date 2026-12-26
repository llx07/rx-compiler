//! RV32IM 的机器中间表示。寄存器分配前完成主要指令选择和指令立即数合法化，
//! ABI 搬运、栈帧布局、溢出栈槽访问和并行复制消解留到汇编生成阶段。

mod visit;

pub use crate::ir::BlockId;

use super::register::Register;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VReg(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StackSlotId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackSlot {
    pub size: u32,
    pub align: u32,
}

#[derive(Debug, Default)]
pub struct StackFrame {
    /// 按栈槽编号索引，记录静态分配和寄存器溢出所需的栈槽。
    pub slots: Vec<StackSlot>,
}

impl StackFrame {
    pub fn alloc_slot(&mut self, size: u32, align: u32) -> StackSlotId {
        let slot = StackSlotId(u32::try_from(self.slots.len()).expect("栈槽编号耗尽"));
        self.slots.push(StackSlot { size, align });
        slot
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AllocatedLocation {
    /// t1、t2、t3 由汇编生成阶段保留，分配器不得使用。
    Register(Register),
    /// 值保存在寄存器分配产生的溢出栈槽中。
    StackSlot(StackSlotId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackAddr {
    pub slot: StackSlotId,
    /// 相对于栈槽起点的字节偏移。
    pub offset: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operand<L> {
    Location(L),
    Imm(i32),
    StackAddr(StackAddr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Address<L> {
    BaseOffset {
        base: L,
        /// 指令选择阶段保证此字节偏移适合有符号 12 位立即数。
        offset: i32,
    },
    /// 栈帧布局确定后再计算实际偏移。
    Stack(StackAddr),
}

#[derive(Debug)]
pub enum Instruction<L> {
    /// 复制值、物化立即数或计算栈地址。
    Copy {
        dst: L,
        src: Operand<L>,
    },
    Unary {
        op: UnaryOp,
        dst: L,
        src: L,
    },
    Binary {
        op: BinaryOp,
        dst: L,
        lhs: L,
        rhs: L,
    },
    BinaryImm {
        op: BinaryImmOp,
        dst: L,
        lhs: L,
        /// 普通立即数为 -2048 至 2047，移位量为 0 至 31。
        imm: i32,
    },
    Load {
        kind: LoadKind,
        dst: L,
        addr: Address<L>,
    },
    Store {
        kind: StoreKind,
        addr: Address<L>,
        value: L,
    },
    /// 先读取全部源操作数，再写入各目标位置。
    ParallelCopy(Vec<(L, Operand<L>)>),
    /// 寄存器分配必须考虑调用对调用者保存寄存器的破坏。
    Call {
        callee: String,
        args: Vec<Operand<L>>,
        dst: Option<L>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Seqz,
    Snez,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Divu,
    Rem,
    Remu,
    And,
    Or,
    Xor,
    Sll,
    Sra,
    Srl,
    Slt,
    Sltu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryImmOp {
    Addi,
    Andi,
    Ori,
    Xori,
    Slli,
    Srli,
    Srai,
    Slti,
    Sltiu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadKind {
    ByteUnsigned,
    Word,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    Byte,
    Word,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchOp {
    Eq,
    Ne,
    Lt,
    Ge,
    Ltu,
    Geu,
}

impl BranchOp {
    pub fn reverse(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Lt => Self::Ge,
            Self::Ge => Self::Lt,
            Self::Ltu => Self::Geu,
            Self::Geu => Self::Ltu,
        }
    }
}

#[derive(Debug)]
pub enum Condition<L> {
    Zero(L),
    NonZero(L),
    Compare { op: BranchOp, lhs: L, rhs: L },
}

#[derive(Debug)]
pub enum Terminator<L> {
    Br(BlockId),
    CondBr {
        condition: Condition<L>,
        then_block: BlockId,
        else_block: BlockId,
    },
    Ret(Option<Operand<L>>),
}

#[derive(Debug)]
pub struct BasicBlock<L> {
    pub instructions: Vec<Instruction<L>>,
    pub terminator: Terminator<L>,
}

#[derive(Debug)]
pub struct Function<L> {
    pub name: String,
    /// 参数在入口处隐式定义，顺序对应 ABI 参数位置。
    pub params: Vec<L>,
    pub stack_frame: StackFrame,
    /// 按块编号索引，首块为函数入口。
    pub blocks: Vec<BasicBlock<L>>,
}

pub type VirtualFunction = Function<VReg>;
pub type AllocatedFunction = Function<AllocatedLocation>;

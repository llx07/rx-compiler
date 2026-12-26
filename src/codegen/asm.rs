use std::fmt::{Display, Write as _};

use super::mir::{
    Address, AllocatedFunction, AllocatedLocation, BinaryImmOp, BinaryOp, BlockId, BranchOp,
    Condition, Instruction, LoadKind, Operand, StackAddr, StackSlotId, StoreKind, Terminator,
    UnaryOp,
};
use super::register::Register;

/// 将已分配寄存器的 MIR 生成为 RV32IM 汇编。
pub fn emit_module(functions: impl IntoIterator<Item = AllocatedFunction>) -> String {
    let mut out = String::from("\t.text\n");
    for function in functions {
        FunctionEmitter {
            out: &mut out,
            frame: FrameLayout::new(&function),
            function: &function,
        }
        .emit();
    }
    out
}

struct FunctionEmitter<'a> {
    out: &'a mut String,
    frame: FrameLayout,
    function: &'a AllocatedFunction,
}

impl FunctionEmitter<'_> {
    fn emit(&mut self) {
        let function = self.function;
        if function.name == "main" {
            writeln!(self.out, "\t.globl main").unwrap();
        }
        writeln!(self.out, "{}:", function.name).unwrap();
        self.emit_prologue();
        self.emit_params();

        for (index, block) in function.blocks.iter().enumerate() {
            writeln!(self.out, ".L{}_bb{index}:", function.name).unwrap();
            for inst in &block.instructions {
                self.emit_instruction(inst);
            }
            self.emit_terminator(index, &block.terminator);
        }
    }

    fn emit_prologue(&mut self) {
        self.emit_addi(Register::Sp, Register::Sp, -self.frame.size);
        for index in 0..self.frame.saved_regs.len() {
            let (reg, offset) = self.frame.saved_regs[index];
            self.emit_stack_access("sw", reg, offset, Register::T2);
        }
    }

    fn emit_epilogue(&mut self) {
        for index in (0..self.frame.saved_regs.len()).rev() {
            let (reg, offset) = self.frame.saved_regs[index];
            self.emit_stack_access("lw", reg, offset, reg);
        }
        self.emit_addi(Register::Sp, Register::Sp, self.frame.size);
        writeln!(self.out, "\tret").unwrap();
    }

    fn emit_params(&mut self) {
        let params = &self.function.params;
        let arg_regs = Register::ARGUMENT_REGISTERS;
        let copies = params
            .iter()
            .zip(arg_regs)
            .map(|(&dst, src)| (dst, Operand::Location(AllocatedLocation::Register(src))))
            .collect();
        self.emit_parallel_copies(copies);

        // 调用者的栈参数从进入函数时的 sp 开始。
        for (index, &dst) in params.iter().skip(arg_regs.len()).enumerate() {
            let incoming = self.frame.size + index as i32 * 4;
            match dst {
                AllocatedLocation::Register(reg) => {
                    self.emit_stack_access("lw", reg, incoming, reg);
                }
                AllocatedLocation::StackSlot(slot) => {
                    let offset = self.frame.slot_offset(slot);
                    if offset != incoming {
                        self.emit_stack_access("lw", Register::T1, incoming, Register::T1);
                        self.emit_stack_access("sw", Register::T1, offset, Register::T2);
                    }
                }
            }
        }
    }

    fn emit_copy(&mut self, dst: AllocatedLocation, src: Operand<AllocatedLocation>) {
        if src == Operand::Location(dst) {
            return;
        }
        match dst {
            AllocatedLocation::Register(reg) => self.load_operand(src, reg),
            AllocatedLocation::StackSlot(slot) => {
                self.emit_stack_store(self.frame.slot_offset(slot), src);
            }
        }
    }

    fn emit_parallel_copies(
        &mut self,
        mut copies: Vec<(AllocatedLocation, Operand<AllocatedLocation>)>,
    ) {
        copies.retain(|&(dst, src)| src != Operand::Location(dst));
        while !copies.is_empty() {
            // 只有旧值不再被读取时，才可覆盖目标位置。
            if let Some(index) = copies
                .iter()
                .position(|&(dst, _)| copies.iter().all(|&(_, src)| src != Operand::Location(dst)))
            {
                let (dst, src) = copies.swap_remove(index);
                self.emit_copy(dst, src);
            } else {
                // 用 t3 保留环中的旧值，普通复制只借用 t1 和 t2。
                let old = Operand::Location(copies[0].0);
                let temp = AllocatedLocation::Register(Register::T3);
                self.emit_copy(temp, old);
                for (_, src) in &mut copies {
                    if *src == old {
                        *src = Operand::Location(temp);
                    }
                }
            }
        }
    }

    fn emit_instruction(&mut self, inst: &Instruction<AllocatedLocation>) {
        match inst {
            Instruction::Copy { dst, src } => self.emit_copy(*dst, *src),
            Instruction::Unary { op, dst, src } => {
                let mnemonic = match op {
                    UnaryOp::Seqz => "seqz",
                    UnaryOp::Snez => "snez",
                };
                let src = self.read_location(*src, Register::T1);
                self.emit_alu(mnemonic, *dst, src);
            }
            Instruction::Binary { op, dst, lhs, rhs } => {
                let mnemonic = match op {
                    BinaryOp::Add => "add",
                    BinaryOp::Sub => "sub",
                    BinaryOp::Mul => "mul",
                    BinaryOp::Div => "div",
                    BinaryOp::Divu => "divu",
                    BinaryOp::Rem => "rem",
                    BinaryOp::Remu => "remu",
                    BinaryOp::And => "and",
                    BinaryOp::Or => "or",
                    BinaryOp::Xor => "xor",
                    BinaryOp::Sll => "sll",
                    BinaryOp::Sra => "sra",
                    BinaryOp::Srl => "srl",
                    BinaryOp::Slt => "slt",
                    BinaryOp::Sltu => "sltu",
                };
                let lhs = self.read_location(*lhs, Register::T1);
                let rhs = self.read_location(*rhs, Register::T2);
                self.emit_alu(mnemonic, *dst, format_args!("{lhs}, {rhs}"));
            }
            Instruction::BinaryImm { op, dst, lhs, imm } => {
                let mnemonic = match op {
                    BinaryImmOp::Addi => "addi",
                    BinaryImmOp::Andi => "andi",
                    BinaryImmOp::Ori => "ori",
                    BinaryImmOp::Xori => "xori",
                    BinaryImmOp::Slli => "slli",
                    BinaryImmOp::Srli => "srli",
                    BinaryImmOp::Srai => "srai",
                    BinaryImmOp::Slti => "slti",
                    BinaryImmOp::Sltiu => "sltiu",
                };
                let lhs = self.read_location(*lhs, Register::T1);
                self.emit_alu(mnemonic, *dst, format_args!("{lhs}, {imm}"));
            }
            Instruction::Load { kind, dst, addr } => {
                let mnemonic = match kind {
                    LoadKind::ByteUnsigned => "lbu",
                    LoadKind::Word => "lw",
                };
                let reg = match dst {
                    AllocatedLocation::Register(reg) => *reg,
                    AllocatedLocation::StackSlot(_) => Register::T1,
                };
                self.emit_memory_access(mnemonic, reg, *addr, reg);
                self.emit_copy(*dst, Operand::Location(AllocatedLocation::Register(reg)));
            }
            Instruction::Store { kind, addr, value } => {
                let mnemonic = match kind {
                    StoreKind::Byte => "sb",
                    StoreKind::Word => "sw",
                };
                let reg = self.read_location(*value, Register::T1);
                self.emit_memory_access(mnemonic, reg, *addr, Register::T2);
            }
            Instruction::ParallelCopy(copies) => self.emit_parallel_copies(copies.clone()),
            Instruction::Call { callee, args, dst } => self.emit_call(callee, args, *dst),
        }
    }

    fn emit_call(
        &mut self,
        callee: &str,
        args: &[Operand<AllocatedLocation>],
        dst: Option<AllocatedLocation>,
    ) {
        let arg_regs = Register::ARGUMENT_REGISTERS;

        for (index, &arg) in args.iter().skip(arg_regs.len()).enumerate() {
            self.emit_stack_store(index as i32 * 4, arg);
        }

        let copies = arg_regs
            .into_iter()
            .zip(args.iter().copied())
            .map(|(reg, arg)| (AllocatedLocation::Register(reg), arg))
            .collect();
        self.emit_parallel_copies(copies);

        writeln!(self.out, "\tcall {callee}").unwrap();
        if let Some(dst) = dst {
            self.emit_copy(
                dst,
                Operand::Location(AllocatedLocation::Register(Register::A0)),
            );
        }
    }

    fn emit_alu(&mut self, mnemonic: &str, dst: AllocatedLocation, operands: impl Display) {
        let reg = match dst {
            AllocatedLocation::Register(reg) => reg,
            AllocatedLocation::StackSlot(_) => Register::T1,
        };
        writeln!(self.out, "\t{mnemonic} {reg}, {operands}").unwrap();
        self.emit_copy(dst, Operand::Location(AllocatedLocation::Register(reg)));
    }

    fn emit_memory_access(
        &mut self,
        mnemonic: &str,
        reg: Register,
        addr: Address<AllocatedLocation>,
        scratch: Register,
    ) {
        match addr {
            Address::BaseOffset { base, offset } => {
                let base = self.read_location(base, scratch);
                writeln!(self.out, "\t{mnemonic} {reg}, {offset}({base})").unwrap();
            }
            Address::Stack(addr) => {
                self.emit_stack_access(mnemonic, reg, self.frame.addr_offset(addr), scratch);
            }
        }
    }

    fn emit_terminator(&mut self, index: usize, term: &Terminator<AllocatedLocation>) {
        let next = BlockId((index + 1) as u32);
        match term {
            Terminator::Br(target) => {
                if *target != next {
                    writeln!(self.out, "\tj .L{}_bb{}", self.function.name, target.0).unwrap();
                }
            }
            Terminator::CondBr {
                condition,
                then_block,
                else_block,
            } => {
                let zero = AllocatedLocation::Register(Register::Zero);
                let (op, lhs, rhs) = match *condition {
                    Condition::Zero(src) => (BranchOp::Eq, src, zero),
                    Condition::NonZero(src) => (BranchOp::Ne, src, zero),
                    Condition::Compare { op, lhs, rhs } => (op, lhs, rhs),
                };
                let lhs = self.read_location(lhs, Register::T1);
                let rhs = self.read_location(rhs, Register::T2);

                // 条件分支只跳过紧邻的 j，优先让下一块自然落入。
                let (then_block, else_block, op) = if *else_block == next {
                    (*else_block, *then_block, op.reverse())
                } else {
                    (*then_block, *else_block, op)
                };
                let branch = match op {
                    BranchOp::Eq => "beq",
                    BranchOp::Ne => "bne",
                    BranchOp::Lt => "blt",
                    BranchOp::Ge => "bge",
                    BranchOp::Ltu => "bltu",
                    BranchOp::Geu => "bgeu",
                };
                let name = &self.function.name;
                writeln!(self.out, "\t{branch} {lhs}, {rhs}, .L{name}_bb{index}_else").unwrap();
                writeln!(self.out, "\tj .L{name}_bb{}", else_block.0).unwrap();
                writeln!(self.out, ".L{name}_bb{index}_else:").unwrap();
                if then_block != next {
                    writeln!(self.out, "\tj .L{name}_bb{}", then_block.0).unwrap();
                }
            }
            Terminator::Ret(value) => {
                if let Some(value) = value {
                    self.load_operand(*value, Register::A0);
                }
                self.emit_epilogue();
            }
        }
    }

    fn read_location(&mut self, src: AllocatedLocation, scratch: Register) -> Register {
        match src {
            AllocatedLocation::Register(reg) => reg,
            AllocatedLocation::StackSlot(slot) => {
                self.emit_stack_access("lw", scratch, self.frame.slot_offset(slot), scratch);
                scratch
            }
        }
    }

    fn load_operand(&mut self, src: Operand<AllocatedLocation>, dst: Register) {
        match src {
            Operand::Location(AllocatedLocation::Register(src)) => {
                self.emit_addi(dst, src, 0);
            }
            Operand::Location(AllocatedLocation::StackSlot(slot)) => {
                let offset = self.frame.slot_offset(slot);
                self.emit_stack_access("lw", dst, offset, dst);
            }
            Operand::Imm(value) => writeln!(self.out, "\tli {dst}, {value}").unwrap(),
            Operand::StackAddr(addr) => {
                self.emit_addi(dst, Register::Sp, self.frame.addr_offset(addr));
            }
        }
    }

    /// 大立即数且源和目标相同时借用 t1，源为 t1 时改用 t2。
    fn emit_addi(&mut self, dst: Register, src: Register, imm: i32) {
        if dst == src && imm == 0 {
            return;
        }
        if fits_i12(imm) {
            writeln!(self.out, "\taddi {dst}, {src}, {imm}").unwrap();
        } else {
            let scratch = if dst != src {
                dst
            } else if src == Register::T1 {
                Register::T2
            } else {
                Register::T1
            };
            writeln!(
                self.out,
                "\tli {scratch}, {imm}\n\tadd {dst}, {src}, {scratch}"
            )
            .unwrap();
        }
    }

    fn emit_stack_store(&mut self, offset: i32, src: Operand<AllocatedLocation>) {
        let reg = match src {
            Operand::Location(AllocatedLocation::Register(reg)) => reg,
            _ => {
                self.load_operand(src, Register::T1);
                Register::T1
            }
        };
        self.emit_stack_access("sw", reg, offset, Register::T2);
    }

    /// 加载可用目标寄存器算地址，存储需要另一个寄存器。
    fn emit_stack_access(&mut self, op: &str, reg: Register, offset: i32, scratch: Register) {
        let sp = Register::Sp;
        if fits_i12(offset) {
            writeln!(self.out, "\t{op} {reg}, {offset}({sp})").unwrap();
        } else {
            self.emit_addi(scratch, sp, offset);
            writeln!(self.out, "\t{op} {reg}, 0({scratch})").unwrap();
        }
    }
}

struct FrameLayout {
    slot_offsets: Vec<i32>,
    saved_regs: Vec<(Register, i32)>,
    size: i32,
}

impl FrameLayout {
    fn new(function: &AllocatedFunction) -> Self {
        let mut saved = Vec::new();
        let mut record_write = |dst| {
            if let AllocatedLocation::Register(reg) = dst
                && (reg == Register::Ra || Register::CALLEE_SAVED.contains(&reg))
                && !saved.contains(&reg)
            {
                saved.push(reg);
            }
        };

        for &param in &function.params {
            record_write(param);
        }
        let mut max_args = 0;
        for inst in function.blocks.iter().flat_map(|block| &block.instructions) {
            match inst {
                Instruction::Copy { dst, .. }
                | Instruction::Unary { dst, .. }
                | Instruction::Binary { dst, .. }
                | Instruction::BinaryImm { dst, .. }
                | Instruction::Load { dst, .. } => record_write(*dst),
                Instruction::Store { .. } => {}
                Instruction::ParallelCopy(copies) => {
                    for &(dst, _) in copies {
                        record_write(dst);
                    }
                }
                Instruction::Call { args, dst, .. } => {
                    max_args = max_args.max(args.len());
                    // call 会覆盖当前函数的返回地址。
                    record_write(AllocatedLocation::Register(Register::Ra));
                    if let Some(dst) = dst {
                        record_write(*dst);
                    }
                }
            }
        }

        let arg_reg_count = Register::ARGUMENT_REGISTERS.len();
        let slots = &function.stack_frame.slots;
        // 布局时同时记录偏移及其是否相对于进入函数时的 sp。
        let mut slot_offsets = vec![(0, false); slots.len()];
        for (index, &param) in function.params.iter().skip(arg_reg_count).enumerate() {
            if let AllocatedLocation::StackSlot(slot) = param {
                slot_offsets[slot.0 as usize] = (index as i32 * 4, true);
            }
        }

        // 从调整后的 sp 起，依次放传给被调用函数的栈参数、寄存器保存槽和 MIR 栈槽。
        let mut size = max_args.saturating_sub(arg_reg_count) as u32 * 4;
        let mut saved_regs = Vec::with_capacity(saved.len());
        for reg in saved {
            saved_regs.push((reg, size as i32));
            size += 4;
        }
        for (slot, (offset, from_old_sp)) in slots.iter().zip(&mut slot_offsets) {
            if !*from_old_sp {
                size = size.next_multiple_of(slot.align);
                *offset = size as i32;
                size += slot.size;
            }
        }

        let size = size.next_multiple_of(16) as i32;
        let slot_offsets = slot_offsets
            .into_iter()
            .map(|(mut offset, from_old_sp)| {
                if from_old_sp {
                    offset += size;
                }
                offset
            })
            .collect();

        Self {
            slot_offsets,
            saved_regs,
            size,
        }
    }

    fn slot_offset(&self, slot: StackSlotId) -> i32 {
        self.slot_offsets[slot.0 as usize]
    }

    fn addr_offset(&self, addr: StackAddr) -> i32 {
        self.slot_offset(addr.slot).wrapping_add(addr.offset)
    }
}

fn fits_i12(offset: i32) -> bool {
    (-2048..=2047).contains(&offset)
}

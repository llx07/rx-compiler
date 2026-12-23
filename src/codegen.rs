mod asm;
pub mod register;
pub mod stack;

use std::fmt::Write;

use crate::codegen::asm::emit_mem;
use crate::ir::{
    BasicBlock, BinaryOp, BlockId, Constant, Function, FunctionId, InstId, InstructionKind,
    IntPredicate, IrTy, Module, Operand, Terminator,
};

use self::asm::emit_addi;
use self::register::Register::{
    self, A0, A1, A2, A3, A4, A5, A6, A7, Ra, Sp, T0, T1, T2, T6, Zero,
};
use self::stack::{StackLayout, StackSlot};

const ARGUMENT_REGISTERS: [Register; 8] = [A0, A1, A2, A3, A4, A5, A6, A7];

pub fn emit_module(module: &Module) -> String {
    let mut out = String::from(".text\n");
    for function in &module.functions {
        let Some(stack) = StackLayout::new(module, function) else {
            continue;
        };
        let frame_size = stack.size.next_multiple_of(16);
        FunctionCodegen {
            out: &mut out,
            module,
            function,
            stack,
            frame_size,
        }
        .emit_function();
    }
    out
}

struct FunctionCodegen<'a> {
    out: &'a mut String,
    module: &'a Module,
    function: &'a Function,
    stack: StackLayout,
    frame_size: u32,
}

impl FunctionCodegen<'_> {
    fn emit_function(&mut self) {
        let name = &self.function.name;
        let body = self
            .function
            .body
            .as_ref()
            .expect("function must have a body");

        if name == "main" {
            writeln!(self.out, ".globl {name}").unwrap();
        }

        writeln!(self.out, "{name}:").unwrap();

        self.emit_prologue();
        for (index, block) in body.blocks.iter().enumerate() {
            writeln!(self.out, ".L{name}.bb{index}:").unwrap();
            self.emit_block(index, block);
        }
        writeln!(self.out, ".L{name}.epilogue:").unwrap();
        self.emit_epilogue();
        writeln!(self.out).unwrap();
    }

    fn emit_prologue(&mut self) {
        emit_addi(self.out, Sp, Sp, -(self.frame_size as i32), T6);
        self.store_slot(self.stack.return_address, Ra, T6);

        if let Some(slot) = self.stack.return_slot {
            self.store_slot(slot, A0, T6);
        }
        let has_sret = self.stack.return_slot.is_some();
        for index in 0..self.function.signature.params.len() {
            let arg_pos = index + usize::from(has_sret);
            let src = if let Some(&reg) = ARGUMENT_REGISTERS.get(arg_pos) {
                reg
            } else {
                let offset = self.frame_size + (arg_pos - ARGUMENT_REGISTERS.len()) as u32 * 4;
                emit_mem(self.out, asm::MemoryOp::Lw, T0, Sp, offset as i32, T6);
                T0
            };

            let slot = self.stack.parameter(index as u32);
            self.store_slot(slot, src, T6);
        }
    }

    fn emit_epilogue(&mut self) {
        self.load_slot(self.stack.return_address, Ra, T6);
        emit_addi(self.out, Sp, Sp, self.frame_size as i32, T6);

        writeln!(self.out, "\tret").unwrap();
    }

    fn emit_block(&mut self, index: usize, block: &BasicBlock) {
        for &id in &block.instructions {
            self.emit_instruction(id);
        }
        self.emit_terminator(
            index,
            block
                .terminator
                .as_ref()
                .expect("block must have a terminator"),
        );
    }

    fn emit_instruction(&mut self, id: InstId) {
        let body = self
            .function
            .body
            .as_ref()
            .expect("function must have a body");
        let inst = &body.instructions[u32::from(id) as usize];
        match &inst.kind {
            InstructionKind::Phi { .. } => self.emit_phi(),
            InstructionKind::Alloca { .. } => self.emit_alloca(),
            InstructionKind::Load { ty, ptr } => self.emit_load(id, ty, *ptr),
            InstructionKind::Store { ty, value, ptr } => self.emit_store(ty, *value, *ptr),
            InstructionKind::GetElementPtr {
                source_ty,
                ptr,
                indices,
            } => self.emit_get_element_ptr(id, source_ty, *ptr, indices),
            InstructionKind::Binary { op, lhs, rhs } => {
                self.emit_binary(id, inst.result_ty(), *op, *lhs, *rhs)
            }
            InstructionKind::ICmp {
                predicate,
                lhs,
                rhs,
            } => self.emit_icmp(id, *predicate, *lhs, *rhs),
            InstructionKind::ZExt { value, .. } => self.emit_zext(id, *value),
            InstructionKind::Call { function, args } => self.emit_call(id, *function, args),
        }
    }

    fn emit_phi(&mut self) {
        // Predecessors materialize incoming values on outgoing edges.
    }

    fn emit_alloca(&mut self) {
        // StackLayout already reserves the slot.
    }

    fn emit_load(&mut self, id: InstId, ty: &IrTy, ptr: Operand) {
        let op = match ty {
            IrTy::I1 => asm::MemoryOp::Lbu,
            IrTy::I32 | IrTy::Ptr => asm::MemoryOp::Lw,
            IrTy::Void => unreachable!("zero-sized load"),
            IrTy::Array { .. } | IrTy::Struct(_) => {
                self.load_aggregate_address(Operand::Instruction(id), T0, T6);
                self.load_operand(ptr, T1, T6);
                self.emit_copy(T0, T1, self.module.size_of(ty));
                return;
            }
        };
        self.load_operand(ptr, T0, T6);
        emit_mem(self.out, op, T0, T0, 0, T6);
        self.store_result(id, T0, T6);
    }

    fn emit_store(&mut self, ty: &IrTy, value: Operand, ptr: Operand) {
        let op = match ty {
            IrTy::I1 => asm::MemoryOp::Sb,
            IrTy::I32 | IrTy::Ptr => asm::MemoryOp::Sw,
            IrTy::Void => unreachable!("zero-sized store"),
            IrTy::Array { .. } | IrTy::Struct(_) => {
                self.load_operand(ptr, T0, T6);
                self.load_aggregate_address(value, T1, T6);
                self.emit_copy(T0, T1, self.module.size_of(ty));
                return;
            }
        };
        self.load_operand(ptr, T0, T6);
        self.load_operand(value, T1, T6);
        emit_mem(self.out, op, T1, T0, 0, T6);
    }

    fn emit_copy(&mut self, dst: Register, src: Register, size: u32) {
        writeln!(self.out, "\tmv {A0}, {dst}").unwrap();
        writeln!(self.out, "\tmv {A1}, {src}").unwrap();
        writeln!(self.out, "\tli {A2}, {size}").unwrap();
        writeln!(self.out, "\tcall memcpy").unwrap();
    }

    fn emit_get_element_ptr(
        &mut self,
        id: InstId,
        source_ty: &IrTy,
        ptr: Operand,
        indices: &[Operand],
    ) {
        self.load_operand(ptr, T0, T6);

        let mut ty = source_ty;
        let mut offset = 0u32; // 还未累加的常数 offset
        for (position, &index) in indices.iter().enumerate() {
            let stride = match (position, ty) {
                (0, _) => self.module.size_of(ty),
                (_, IrTy::Array { element, .. }) => {
                    ty = element;
                    self.module.size_of(ty)
                }
                (_, IrTy::Struct(struct_id)) => {
                    let Operand::Constant(Constant::I32(field)) = index else {
                        unreachable!("struct index must be a constant i32");
                    };
                    offset = offset.wrapping_add(self.module.field_offset(*struct_id, field));
                    let fields = self.module.structs[u32::from(*struct_id) as usize]
                        .fields
                        .as_ref()
                        .expect("struct must be defined before computing its layout");
                    ty = &fields[field as usize];
                    continue;
                }
                _ => unreachable!("subsequent indices require an aggregate type"),
            };

            if let Operand::Constant(Constant::I32(index)) = index {
                offset = offset.wrapping_add(index.wrapping_mul(stride));
            } else {
                self.load_operand(index, T1, T6);
                writeln!(self.out, "\tli {T2}, {}", stride as i32).unwrap();
                writeln!(self.out, "\tmul {T1}, {T1}, {T2}").unwrap();
                writeln!(self.out, "\tadd {T0}, {T0}, {T1}").unwrap();
            }
        }

        if offset != 0 {
            emit_addi(self.out, T0, T0, offset as i32, T6);
        }
        self.store_result(id, T0, T6);
    }

    fn emit_binary(
        &mut self,
        id: InstId,
        ty: Option<&IrTy>,
        op: BinaryOp,
        lhs: Operand,
        rhs: Operand,
    ) {
        match (ty, op) {
            (Some(IrTy::I32), _) => {}
            (Some(IrTy::I1), BinaryOp::And | BinaryOp::Or | BinaryOp::Xor) => {}
            (ty, _) => unimplemented!("binary operation {op:?} with result type {ty:?}"),
        }
        let mnemonic = match op {
            BinaryOp::Add => "add",
            BinaryOp::Sub => "sub",
            BinaryOp::Mul => "mul",
            BinaryOp::SDiv => "div",
            BinaryOp::UDiv => "divu",
            BinaryOp::SRem => "rem",
            BinaryOp::URem => "remu",
            BinaryOp::And => "and",
            BinaryOp::Or => "or",
            BinaryOp::Xor => "xor",
            BinaryOp::Shl => "sll",
            BinaryOp::AShr => "sra",
            BinaryOp::LShr => "srl",
        };
        self.load_operand(lhs, T0, T6);
        self.load_operand(rhs, T1, T6);
        writeln!(self.out, "\t{mnemonic} {T0}, {T0}, {T1}").unwrap();
        self.store_result(id, T0, T6);
    }

    fn emit_icmp(&mut self, id: InstId, predicate: IntPredicate, lhs: Operand, rhs: Operand) {
        use IntPredicate::*;

        let ty = lhs.ty(self.function);
        match (ty, predicate) {
            (IrTy::I32, _) | (IrTy::I1, Eq | Ne | Ult | Ule | Ugt | Uge) => {}
            _ => unimplemented!("comparison {predicate:?} for {ty:?}"),
        }

        self.load_operand(lhs, T0, T6);
        self.load_operand(rhs, T1, T6);

        let (mnemonic, left, right) = match predicate {
            Eq | Ne => ("xor", T0, T1),
            Slt | Sge => ("slt", T0, T1),
            Sle | Sgt => ("slt", T1, T0),
            Ult | Uge => ("sltu", T0, T1),
            Ule | Ugt => ("sltu", T1, T0),
        };
        writeln!(self.out, "\t{mnemonic} {T0}, {left}, {right}").unwrap();

        match predicate {
            Eq => writeln!(self.out, "\tseqz {T0}, {T0}").unwrap(),
            // For i1, xor already produces the boolean result.
            Ne if *ty == IrTy::I32 => writeln!(self.out, "\tsnez {T0}, {T0}").unwrap(),
            Sle | Sge | Ule | Uge => writeln!(self.out, "\txori {T0}, {T0}, 1").unwrap(),
            _ => {}
        }
        self.store_result(id, T0, T6);
    }

    fn emit_zext(&mut self, id: InstId, value: Operand) {
        self.load_operand(value, T0, T6);
        self.store_result(id, T0, T6);
    }

    fn emit_call(&mut self, id: InstId, function: FunctionId, args: &[Operand]) {
        let callee = &self.module.functions[u32::from(function) as usize];
        let result = &callee.signature.result;
        let has_sret = result.is_aggregate();
        if has_sret {
            self.load_aggregate_address(Operand::Instruction(id), A0, T6);
        }
        for (index, &arg) in args.iter().enumerate() {
            let arg_pos = index + usize::from(has_sret);
            let reg = ARGUMENT_REGISTERS.get(arg_pos).copied().unwrap_or(T0);
            if arg.ty(self.function).is_aggregate() {
                self.load_aggregate_address(arg, reg, T6);
            } else {
                self.load_operand(arg, reg, T6);
            }
            if arg_pos >= ARGUMENT_REGISTERS.len() {
                let offset = (arg_pos - ARGUMENT_REGISTERS.len()) as i32 * 4;
                emit_mem(self.out, asm::MemoryOp::Sw, reg, Sp, offset, T6);
            }
        }

        writeln!(self.out, "\tcall {}", callee.name).unwrap();
        if !has_sret && *result != IrTy::Void {
            self.store_result(id, A0, T6);
        }
    }

    fn emit_terminator(&mut self, index: usize, term: &Terminator) {
        let from = BlockId(index as u32);
        match *term {
            Terminator::Br(block) => {
                let copies = self.collect_phi_copies(from, block);
                self.emit_phi_copies(copies);
                let block = u32::from(block);
                writeln!(self.out, "\tj .L{}.bb{block}", self.function.name).unwrap();
            }
            Terminator::CondBr {
                condition,
                then_block,
                else_block,
            } => {
                let then_copies = self.collect_phi_copies(from, then_block);
                let else_copies = self.collect_phi_copies(from, else_block);
                self.load_operand(condition, T0, T6);
                let then_id = u32::from(then_block);
                let else_id = u32::from(else_block);
                // Jump to each target with the wider range of j.
                writeln!(
                    self.out,
                    "\tbeq {T0}, {Zero}, .L{}.bb{index}.else",
                    self.function.name
                )
                .unwrap();
                if then_copies.is_empty() {
                    writeln!(self.out, "\tj .L{}.bb{then_id}", self.function.name).unwrap();
                } else { // 跳到 then 防止 beq 越界
                    writeln!(self.out, "\tj .L{}.bb{index}.then", self.function.name).unwrap();
                }
                
                writeln!(self.out, ".L{}.bb{index}.else:", self.function.name).unwrap();
                self.emit_phi_copies(else_copies);
                writeln!(self.out, "\tj .L{}.bb{else_id}", self.function.name).unwrap();

                if !then_copies.is_empty() {
                    writeln!(self.out, ".L{}.bb{index}.then:", self.function.name).unwrap();
                    self.emit_phi_copies(then_copies);
                    writeln!(self.out, "\tj .L{}.bb{then_id}", self.function.name).unwrap();
                }
            }
            Terminator::Ret(value) => {
                if let Some(slot) = self.stack.return_slot {
                    self.load_slot(slot, T0, T6);
                    self.load_aggregate_address(value, T1, T6);
                    self.emit_copy(T0, T1, self.module.size_of(&self.function.signature.result));
                } else if value != Operand::Void {
                    self.load_operand(value, A0, T6);
                }
                writeln!(self.out, "\tj .L{}.epilogue", self.function.name).unwrap();
            }
        }
    }

    fn collect_phi_copies(&self, from: BlockId, to: BlockId) -> Vec<(InstId, Operand)> {
        let body = self
            .function
            .body
            .as_ref()
            .expect("function must have a body");
        let mut copies = Vec::new();
        for &id in &body.blocks[usize::from(to)].instructions {
            let InstructionKind::Phi { ty, incoming } =
                &body.instructions[u32::from(id) as usize].kind
            else {
                break;
            };
            match ty {
                IrTy::I1 | IrTy::I32 | IrTy::Ptr => {}
                IrTy::Void => unreachable!("zero-sized phi"),
                IrTy::Array { .. } | IrTy::Struct(_) => unimplemented!("aggregate phi"),
            }
            let &(_, src) = incoming
                .iter()
                .find(|(pred, _)| *pred == from)
                .expect("phi must have an incoming value for predecessor");
            if src != Operand::Instruction(id) {
                copies.push((id, src));
            }
        }
        copies
    }

    fn emit_phi_copies(&mut self, mut pending: Vec<(InstId, Operand)>) {
        while let Some(pos) = pending.iter().position(|&(dst, _)| {
            !pending
                .iter()
                .any(|&(_, src)| src == Operand::Instruction(dst))
        }) {
            let (dst, src) = pending.swap_remove(pos);
            self.load_operand(src, T0, T6);
            self.store_result(dst, T0, T6);
        }

        // Every remaining entry is part of a disjoint cycle.
        while let Some((start_dst, mut src)) = pending.pop() {
            self.load_operand(Operand::Instruction(start_dst), T2, T6);
            let mut dst = start_dst;
            loop {
                if src == Operand::Instruction(start_dst) {
                    self.store_result(dst, T2, T6);
                    break;
                }
                self.load_operand(src, T0, T6);
                self.store_result(dst, T0, T6);
                let Operand::Instruction(next_dst) = src else {
                    unreachable!("cycle operand must be a phi instruction");
                };
                let pos = pending
                    .iter()
                    .position(|&(d, _)| d == next_dst)
                    .expect("cycle must be closed");
                let (_, next_src) = pending.swap_remove(pos);
                dst = next_dst;
                src = next_src;
            }
        }
    }

    fn load_operand(&mut self, operand: Operand, dst: Register, scratch: Register) {
        match operand {
            Operand::Constant(constant) => {
                let value = match constant {
                    Constant::I1(value) => u32::from(value),
                    Constant::I32(value) => value,
                };
                writeln!(self.out, "\tli {dst}, {value}").unwrap();
            }
            Operand::Parameter(idx) => self.load_slot(self.stack.parameter(idx), dst, scratch),
            Operand::Instruction(inst_id) => {
                let body = self
                    .function
                    .body
                    .as_ref()
                    .expect("function must have a body");
                let inst = &body.instructions[u32::from(inst_id) as usize];
                let slot = self
                    .stack
                    .instruction(inst_id)
                    .expect("load_operand should be use with an instruction with result");
                if matches!(inst.kind, InstructionKind::Alloca { .. }) {
                    self.load_slot_address(slot, dst, scratch);
                } else {
                    self.load_slot(slot, dst, scratch);
                }
            }
            Operand::Void => panic!("operand must not be void"),
        }
    }

    fn load_aggregate_address(&mut self, operand: Operand, dst: Register, scratch: Register) {
        match operand {
            Operand::Instruction(id) => {
                let slot = self
                    .stack
                    .instruction(id)
                    .expect("aggregate result must have a stack slot");
                self.load_slot_address(slot, dst, scratch);
            }
            Operand::Parameter(index) => {
                self.load_slot(self.stack.parameter(index), dst, scratch);
            }
            _ => unreachable!("expected an aggregate operand"),
        }
    }

    fn store_result(&mut self, id: InstId, src: Register, scratch: Register) {
        self.store_slot(
            self.stack
                .instruction(id)
                .expect("store_result should be use with an instruction with result"),
            src,
            scratch,
        );
    }

    fn load_slot(&mut self, slot: StackSlot, dst: Register, scratch: Register) {
        let op = match slot.size {
            1 => asm::MemoryOp::Lbu,
            4 => asm::MemoryOp::Lw,
            _ => unreachable!("unsupported scalar slot size: {}", slot.size),
        };
        emit_mem(self.out, op, dst, Sp, slot.offset as i32, scratch);
    }

    fn store_slot(&mut self, slot: StackSlot, src: Register, scratch: Register) {
        let op = match slot.size {
            1 => asm::MemoryOp::Sb,
            4 => asm::MemoryOp::Sw,
            _ => unreachable!("unsupported scalar slot size: {}", slot.size),
        };
        emit_mem(self.out, op, src, Sp, slot.offset as i32, scratch);
    }

    fn load_slot_address(&mut self, slot: StackSlot, dst: Register, scratch: Register) {
        emit_addi(self.out, dst, Sp, slot.offset as i32, scratch);
    }
}

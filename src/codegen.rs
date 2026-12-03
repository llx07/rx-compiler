mod asm;
pub mod register;
pub mod stack;

use std::fmt::Write;

use crate::codegen::asm::emit_mem;
use crate::ir::{BasicBlock, Function, InstId, IrTy, Module, Operand, Terminator};

use self::asm::emit_addi;
use self::register::Register::{self, A0, A1, A2, A3, A4, A5, A6, A7, Ra, Sp, T0, T1, Zero};
use self::stack::{StackLayout, StackSlot};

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
            self.emit_block(block);
        }
        writeln!(self.out, ".L{name}.epilogue:").unwrap();
        self.emit_epilogue();
        writeln!(self.out).unwrap();
    }

    fn emit_prologue(&mut self) {
        const ARGUMENT_REGISTERS: [Register; 8] = [A0, A1, A2, A3, A4, A5, A6, A7];

        emit_addi(self.out, Sp, Sp, -(self.frame_size as i32), T0);
        emit_mem(self.out, asm::MemoryOp::Sw, Ra, Sp, 0, T0);

        for (index, ty) in self.function.signature.params.iter().enumerate() {
            let op = match ty {
                IrTy::I1 | IrTy::I8 => asm::MemoryOp::Sb,
                IrTy::I32 | IrTy::Ptr => asm::MemoryOp::Sw,
                IrTy::Void => unreachable!("zero-sized parameter"),
                IrTy::Array { .. } | IrTy::Struct(_) => todo!("aggregate parameters"),
            };

            let src = if let Some(&reg) = ARGUMENT_REGISTERS.get(index) {
                reg
            } else {
                let offset = self.frame_size + (index - ARGUMENT_REGISTERS.len()) as u32 * 4;
                emit_mem(self.out, asm::MemoryOp::Lw, T0, Sp, offset as i32, T1);
                T0
            };

            let slot = self.stack.parameter(index as u32);
            emit_mem(self.out, op, src, Sp, slot.offset as i32, T1);
        }
    }

    fn emit_epilogue(&mut self) {
        emit_mem(self.out, asm::MemoryOp::Lw, Ra, Sp, 0, T0);
        emit_addi(self.out, Sp, Sp, self.frame_size as i32, T0);

        writeln!(self.out, "ret").unwrap();
    }

    fn emit_block(&mut self, block: &BasicBlock) {
        for &id in &block.instructions {
            self.emit_instruction(id);
        }
        self.emit_terminator(
            block
                .terminator
                .as_ref()
                .expect("block must have a terminator"),
        );
    }

    fn emit_instruction(&mut self, _id: InstId) {
        todo!()
    }

    fn emit_terminator(&mut self, term: &Terminator) {
        let name = &self.function.name;
        match *term {
            Terminator::Br(block) => {
                let block = u32::from(block);
                writeln!(self.out, "\tj .L{name}.bb{block}").unwrap();
            }
            Terminator::CondBr {
                condition,
                then_block,
                else_block,
            } => {
                self.load_operand(condition, T0);
                let then_block = u32::from(then_block);
                let else_block = u32::from(else_block);
                writeln!(self.out, "\tbne {T0}, {Zero}, .L{name}.bb{then_block}").unwrap();
                writeln!(self.out, "\tj .L{name}.bb{else_block}").unwrap();
            }
            Terminator::Ret(value) => {
                if value != Operand::Void {
                    self.load_operand(value, A0);
                }
                writeln!(self.out, "\tj .L{name}.epilogue").unwrap();
            }
        }
    }

    fn load_operand(&mut self, _operand: Operand, _dst: Register) {
        todo!()
    }

    fn store_result(&mut self, _id: InstId, _src: Register) {
        todo!()
    }

    fn load_slot(&mut self, _slot: StackSlot, _dst: Register) {
        todo!()
    }

    fn store_slot(&mut self, _slot: StackSlot, _src: Register) {
        todo!()
    }

    fn load_slot_address(&mut self, _slot: StackSlot, _dst: Register) {
        todo!()
    }
}

pub mod register;
pub mod stack;

use std::fmt::Write;

use crate::ir::{BasicBlock, Function, InstId, Module, Operand, Terminator};

use self::register::Register;
use self::stack::{StackLayout, StackSlot};

pub fn emit_module(module: &Module) -> String {
    let mut out = String::from(".text\n");
    for function in &module.functions {
        let Some(stack) = StackLayout::new(module, function) else {
            continue;
        };
        FunctionCodegen {
            out: &mut out,
            module,
            function,
            stack,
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
            writeln!(self.out, " {name}").unwrap();
        }

        writeln!(self.out, "{name}:").unwrap();

        self.emit_prologue();
        for (index, block) in body.blocks.iter().enumerate() {
            writeln!(self.out, ".L{name}.bb{index}:").unwrap();
            self.emit_block(block);
        }
        self.emit_epilogue();
        writeln!(self.out).unwrap();
    }

    fn emit_prologue(&mut self) {
        todo!()
    }

    fn emit_epilogue(&mut self) {
        todo!()
    }

    fn emit_block(&mut self, _block: &BasicBlock) {
        todo!()
    }

    fn emit_instruction(&mut self, _id: InstId) {
        todo!()
    }

    fn emit_terminator(&mut self, _term: &Terminator) {
        todo!()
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

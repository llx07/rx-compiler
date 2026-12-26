use std::collections::HashMap;

use super::mir::{
    Address, AllocatedFunction, AllocatedLocation, BasicBlock, Condition, Function, Instruction,
    Operand, Terminator, VReg, VirtualFunction,
};

pub fn allocate(function: VirtualFunction) -> AllocatedFunction {
    let Function {
        name,
        params,
        mut stack_frame,
        blocks,
    } = function;
    let mut slots = HashMap::new();
    let mut slot = |reg| {
        let id = slots
            .entry(reg)
            .or_insert_with(|| stack_frame.alloc_slot(4, 4));
        AllocatedLocation::StackSlot(*id)
    };
    let params = params.into_iter().map(&mut slot).collect();
    let blocks = blocks
        .into_iter()
        .map(|block| BasicBlock {
            instructions: block
                .instructions
                .into_iter()
                .map(|inst| instruction(inst, &mut slot))
                .collect(),
            terminator: match block.terminator {
                Terminator::Br(target) => Terminator::Br(target),
                Terminator::CondBr {
                    condition,
                    then_block,
                    else_block,
                } => Terminator::CondBr {
                    condition: match condition {
                        Condition::Zero(reg) => Condition::Zero(slot(reg)),
                        Condition::NonZero(reg) => Condition::NonZero(slot(reg)),
                        Condition::Compare { op, lhs, rhs } => Condition::Compare {
                            op,
                            lhs: slot(lhs),
                            rhs: slot(rhs),
                        },
                    },
                    then_block,
                    else_block,
                },
                Terminator::Ret(value) => {
                    Terminator::Ret(value.map(|value| operand(value, &mut slot)))
                }
            },
        })
        .collect();
    Function {
        name,
        params,
        stack_frame,
        blocks,
    }
}

fn instruction(
    inst: Instruction<VReg>,
    slot: &mut impl FnMut(VReg) -> AllocatedLocation,
) -> Instruction<AllocatedLocation> {
    use Instruction::*;
    match inst {
        Copy { dst, src } => Copy {
            dst: slot(dst),
            src: operand(src, slot),
        },
        Unary { op, dst, src } => Unary {
            op,
            dst: slot(dst),
            src: slot(src),
        },
        Binary { op, dst, lhs, rhs } => Binary {
            op,
            dst: slot(dst),
            lhs: slot(lhs),
            rhs: slot(rhs),
        },
        BinaryImm { op, dst, lhs, imm } => BinaryImm {
            op,
            dst: slot(dst),
            lhs: slot(lhs),
            imm,
        },
        Load { kind, dst, addr } => Load {
            kind,
            dst: slot(dst),
            addr: address(addr, slot),
        },
        Store { kind, addr, value } => Store {
            kind,
            addr: address(addr, slot),
            value: slot(value),
        },
        ParallelCopy(copies) => ParallelCopy(
            copies
                .into_iter()
                .map(|(dst, src)| (slot(dst), operand(src, slot)))
                .collect(),
        ),
        Call { callee, args, dst } => Call {
            callee,
            args: args.into_iter().map(|arg| operand(arg, slot)).collect(),
            dst: dst.map(slot),
        },
    }
}

fn operand(
    value: Operand<VReg>,
    slot: &mut impl FnMut(VReg) -> AllocatedLocation,
) -> Operand<AllocatedLocation> {
    match value {
        Operand::Location(reg) => Operand::Location(slot(reg)),
        Operand::Imm(value) => Operand::Imm(value),
        Operand::StackAddr(addr) => Operand::StackAddr(addr),
    }
}

fn address(
    addr: Address<VReg>,
    slot: &mut impl FnMut(VReg) -> AllocatedLocation,
) -> Address<AllocatedLocation> {
    match addr {
        Address::BaseOffset { base, offset } => Address::BaseOffset {
            base: slot(base),
            offset,
        },
        Address::Stack(addr) => Address::Stack(addr),
    }
}

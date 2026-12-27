mod interval;
mod liveness;

use std::cmp::Reverse;

use super::mir::{
    Address, AllocatedFunction, AllocatedLocation, BasicBlock, Condition, Function, Instruction,
    Operand, StackFrame, Terminator, VReg, VirtualFunction,
};
use super::register::Register;
use interval::{Interval, build_intervals};

struct Active {
    interval: Interval,
    physical: Register,
}

fn linear_scan(intervals: Vec<Interval>, frame: &mut StackFrame) -> Vec<Option<AllocatedLocation>> {
    // MIR 优化后，虚拟寄存器编号可能不连续。
    let count = intervals
        .iter()
        .map(|i| i.reg.0 as usize + 1)
        .max()
        .unwrap_or(0);
    let mut locations = vec![None; count];
    let mut active = Vec::<Active>::new();
    let mut used = [false; 32];

    for interval in intervals {
        active.retain(|a| a.interval.end() >= interval.start());
        let mut conflicts = [0usize; 32];
        for a in &active {
            if a.interval.intersects(&interval) {
                conflicts[a.physical as usize] += 1;
            }
        }
        let free = |reg: &Register| conflicts[*reg as usize] == 0;
        let copy_preferences = interval
            .copy_partners
            .iter()
            .filter_map(|partner| match locations[partner.0 as usize] {
                Some(AllocatedLocation::Register(physical)) => Some(physical),
                _ => None,
            });
        let available = if interval.crosses_call {
            copy_preferences
                .filter(|reg| Register::CALLEE_SAVED.contains(reg))
                .chain(Register::CALLEE_SAVED)
                .find(free)
        } else {
            let used_callee_saved = Register::CALLEE_SAVED
                .into_iter()
                .filter(|&reg| used[reg as usize]);
            interval
                .abi_preference
                .into_iter()
                .chain(copy_preferences)
                .chain(used_callee_saved)
                .chain(Register::CALLER_SAVED)
                .chain(Register::CALLEE_SAVED)
                .find(free)
        };

        let physical = if let Some(reg) = available {
            reg
        } else {
            let slot = Some(AllocatedLocation::StackSlot(frame.alloc_slot(4, 4)));
            // 优先溢出读写次数少的区间，同权时选择结束最晚的区间。
            let spill_key = |i: &Interval| (Reverse(i.weight), i.end());
            let victim = active
                .iter()
                .enumerate()
                .filter(|(_, a)| {
                    !interval.crosses_call || Register::CALLEE_SAVED.contains(&a.physical)
                })
                // 同一寄存器可被多个区间复用，单次淘汰必须能解除全部冲突。
                .filter(|(_, a)| {
                    conflicts[a.physical as usize] == 1 && a.interval.intersects(&interval)
                })
                .max_by_key(|(_, a)| spill_key(&a.interval));
            let Some((index, _)) =
                victim.filter(|(_, a)| spill_key(&a.interval) > spill_key(&interval))
            else {
                locations[interval.reg.0 as usize] = slot;
                continue;
            };

            let victim = active.swap_remove(index);
            locations[victim.interval.reg.0 as usize] = slot;
            victim.physical
        };

        used[physical as usize] = true;
        locations[interval.reg.0 as usize] = Some(AllocatedLocation::Register(physical));
        active.push(Active { interval, physical });
    }
    locations
}

pub fn allocate(mut function: VirtualFunction) -> AllocatedFunction {
    let intervals = build_intervals(&function);
    let locations = linear_scan(intervals, &mut function.stack_frame);
    let location = |reg: VReg| locations[reg.0 as usize].unwrap();
    let Function {
        name,
        params,
        stack_frame,
        blocks,
    } = function;
    let params = params.into_iter().map(location).collect();
    let blocks = blocks
        .into_iter()
        .map(|block| BasicBlock {
            instructions: block
                .instructions
                .into_iter()
                .map(|inst| instruction(inst, &location))
                .collect(),
            terminator: match block.terminator {
                Terminator::Br(target) => Terminator::Br(target),
                Terminator::CondBr {
                    condition,
                    then_block,
                    else_block,
                } => Terminator::CondBr {
                    condition: match condition {
                        Condition::Zero(reg) => Condition::Zero(location(reg)),
                        Condition::NonZero(reg) => Condition::NonZero(location(reg)),
                        Condition::Compare { op, lhs, rhs } => Condition::Compare {
                            op,
                            lhs: location(lhs),
                            rhs: location(rhs),
                        },
                    },
                    then_block,
                    else_block,
                },
                Terminator::Ret(value) => {
                    Terminator::Ret(value.map(|value| operand(value, &location)))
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
    location: &impl Fn(VReg) -> AllocatedLocation,
) -> Instruction<AllocatedLocation> {
    use Instruction::*;
    match inst {
        Copy { dst, src } => Copy {
            dst: location(dst),
            src: operand(src, location),
        },
        Unary { op, dst, src } => Unary {
            op,
            dst: location(dst),
            src: location(src),
        },
        Binary { op, dst, lhs, rhs } => Binary {
            op,
            dst: location(dst),
            lhs: location(lhs),
            rhs: location(rhs),
        },
        BinaryImm { op, dst, lhs, imm } => BinaryImm {
            op,
            dst: location(dst),
            lhs: location(lhs),
            imm,
        },
        Load { kind, dst, addr } => Load {
            kind,
            dst: location(dst),
            addr: address(addr, location),
        },
        Store { kind, addr, value } => Store {
            kind,
            addr: address(addr, location),
            value: location(value),
        },
        ParallelCopy(copies) => ParallelCopy(
            copies
                .into_iter()
                .map(|(dst, src)| (location(dst), operand(src, location)))
                .collect(),
        ),
        Call { callee, args, dst } => Call {
            callee,
            args: args.into_iter().map(|arg| operand(arg, location)).collect(),
            dst: dst.map(location),
        },
    }
}

fn operand(
    value: Operand<VReg>,
    location: &impl Fn(VReg) -> AllocatedLocation,
) -> Operand<AllocatedLocation> {
    match value {
        Operand::Location(reg) => Operand::Location(location(reg)),
        Operand::Imm(value) => Operand::Imm(value),
        Operand::StackAddr(addr) => Operand::StackAddr(addr),
    }
}

fn address(
    addr: Address<VReg>,
    location: &impl Fn(VReg) -> AllocatedLocation,
) -> Address<AllocatedLocation> {
    match addr {
        Address::BaseOffset { base, offset } => Address::BaseOffset {
            base: location(base),
            offset,
        },
        Address::Stack(addr) => Address::Stack(addr),
    }
}

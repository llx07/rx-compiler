use std::fmt::{self, Write};

use super::register::Register;

pub(super) fn emit_addi(
    out: &mut String,
    dst: Register,
    src: Register,
    imm: i32,
    scratch: Register,
) {
    if (-2048..=2047).contains(&imm) {
        writeln!(out, "\taddi {dst}, {src}, {imm}").unwrap();
    } else {
        assert!(scratch != src && scratch != Register::Zero);
        writeln!(out, "\tli {scratch}, {imm}").unwrap();
        writeln!(out, "\tadd {dst}, {src}, {scratch}").unwrap();
    }
}

pub(super) enum MemoryOp {
    Lb,
    Lbu,
    Lh,
    Lhu,
    Lw,
    Sb,
    Sh,
    Sw,
}

impl fmt::Display for MemoryOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lb => "lb",
            Self::Lbu => "lbu",
            Self::Lh => "lh",
            Self::Lhu => "lhu",
            Self::Lw => "lw",
            Self::Sb => "sb",
            Self::Sh => "sh",
            Self::Sw => "sw",
        })
    }
}

/// Large offsets use a writable `scratch` distinct from `base` and any store source.
pub(super) fn emit_mem(
    out: &mut String,
    op: MemoryOp,
    reg: Register,
    base: Register,
    offset: i32,
    scratch: Register,
) {
    if (-2048..=2047).contains(&offset) {
        writeln!(out, "\t{op} {reg}, {offset}({base})").unwrap();
    } else {
        assert!(scratch != base && scratch != Register::Zero);
        if matches!(op, MemoryOp::Sb | MemoryOp::Sh | MemoryOp::Sw) {
            assert_ne!(scratch, reg);
        }
        writeln!(out, "\tli {scratch}, {offset}").unwrap();
        writeln!(out, "\tadd {scratch}, {scratch}, {base}").unwrap();
        writeln!(out, "\t{op} {reg}, 0({scratch})").unwrap();
    }
}

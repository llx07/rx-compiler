use crate::ir::{Function, InstId, InstructionKind, Module};

use super::ARGUMENT_REGISTERS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackSlot {
    pub offset: u32,
    pub size: u32,
}

pub struct StackLayout {
    /// Slot area size before frame alignment.
    pub size: u32,
    pub return_address: StackSlot,
    parameters: Vec<StackSlot>,
    instructions: Vec<Option<StackSlot>>,
}

impl StackLayout {
    pub fn new(module: &Module, function: &Function) -> Option<Self> {
        let body = function.body.as_ref()?;
        let max_args = body
            .instructions
            .iter()
            .filter_map(|inst| match &inst.kind {
                InstructionKind::Call { args, .. } => Some(args.len()),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        // The callee reads stack arguments starting at the caller's sp.
        let return_address = StackSlot {
            offset: max_args.saturating_sub(ARGUMENT_REGISTERS.len()) as u32 * 4,
            size: 4,
        };
        let mut size = return_address.offset + return_address.size;
        let mut allocate = |ty| {
            let offset = size.next_multiple_of(module.align_of(ty));
            let slot = StackSlot {
                offset,
                size: module.size_of(ty),
            };
            size = offset + slot.size;
            slot
        };

        let parameters = function
            .signature
            .params
            .iter()
            .map(&mut allocate)
            .collect();
        let instructions = body
            .instructions
            .iter()
            .map(|inst| {
                let ty = match &inst.kind {
                    // The result is the address of the allocated slot.
                    InstructionKind::Alloca { ty } => Some(ty),
                    _ => inst.result_ty(),
                };
                ty.map(&mut allocate)
            })
            .collect();

        Some(Self {
            size,
            return_address,
            parameters,
            instructions,
        })
    }

    pub fn parameter(&self, index: u32) -> StackSlot {
        self.parameters[index as usize]
    }

    pub fn instruction(&self, id: InstId) -> Option<StackSlot> {
        self.instructions[u32::from(id) as usize]
    }
}

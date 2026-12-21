use crate::ir::{Function, InstId, InstructionKind, IrTy, Module};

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
    pub return_slot: Option<StackSlot>,
    parameters: Vec<StackSlot>,
    instructions: Vec<Option<StackSlot>>,
}

impl StackLayout {
    pub fn new(module: &Module, function: &Function) -> Option<Self> {
        let body = function.body.as_ref()?;
        let active_insts = || {
            body.blocks
                .iter()
                .flat_map(|block| block.instructions.iter().copied())
        };
        let max_args = active_insts()
            .map(|id| &body.instructions[u32::from(id) as usize])
            .filter_map(|inst| match &inst.kind {
                InstructionKind::Call { function, args } => {
                    let callee = &module.functions[u32::from(*function) as usize];
                    Some(args.len() + usize::from(callee.signature.result.is_aggregate()))
                }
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

        let return_slot = function
            .signature
            .result
            .is_aggregate()
            .then(|| allocate(&IrTy::Ptr));
        let parameters = function
            .signature
            .params
            .iter()
            .map(|ty| if ty.is_aggregate() { &IrTy::Ptr } else { ty })
            .map(&mut allocate)
            .collect();
        let mut instructions = vec![None; body.instructions.len()];
        for id in active_insts() {
            let index = u32::from(id) as usize;
            debug_assert!(
                instructions[index].is_none(),
                "instruction defined more than once"
            );
            let inst = &body.instructions[index];
            let ty = match &inst.kind {
                // The result is the address of the allocated slot.
                InstructionKind::Alloca { ty } => Some(ty),
                _ => inst.result_ty(),
            };
            instructions[index] = ty.map(&mut allocate);
        }

        Some(Self {
            size,
            return_address,
            return_slot,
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

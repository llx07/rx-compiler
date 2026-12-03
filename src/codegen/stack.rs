use crate::ir::{Function, InstId, InstructionKind, Module};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackSlot {
    pub offset: u32,
    pub size: u32,
}

pub struct StackLayout {
    /// Slot area size before frame alignment.
    pub size: u32,
    parameters: Vec<StackSlot>,
    instructions: Vec<Option<StackSlot>>,
}

impl StackLayout {
    pub fn new(module: &Module, function: &Function) -> Option<Self> {
        let body = function.body.as_ref()?;
        let mut size = 4u32; // HACK: start from 4 for saving ra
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

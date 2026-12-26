use crate::ir::{FunctionBody, InstId, InstructionKind, Operand};

pub(super) fn run(body: &mut FunctionBody) -> bool {
    let mut live = vec![false; body.instructions.len()];
    let mut worklist = Vec::new();

    for block in &body.blocks {
        for &id in &block.instructions {
            let essential = match &body.instructions[usize::from(id)].kind {
                InstructionKind::Store { .. } | InstructionKind::Call { .. } => true,
                InstructionKind::Phi { .. }
                | InstructionKind::Alloca { .. }
                | InstructionKind::Load { .. }
                | InstructionKind::GetElementPtr { .. }
                | InstructionKind::Binary { .. }
                | InstructionKind::ICmp { .. }
                | InstructionKind::ZExt { .. } => false,
            };
            if essential {
                mark_live(Operand::Instruction(id), &mut live, &mut worklist);
            }
        }
        block
            .terminator
            .as_ref()
            .expect("block must have a terminator")
            .for_each_operand(|operand| mark_live(operand, &mut live, &mut worklist));
    }

    while let Some(id) = worklist.pop() {
        body.instructions[usize::from(id)]
            .kind
            .for_each_operand(|operand| mark_live(operand, &mut live, &mut worklist));
    }

    // 只从基本块移除死指令，保留指令表中的原编号。
    let mut changed = false;
    for block in &mut body.blocks {
        let before = block.instructions.len();
        block.instructions.retain(|&id| live[usize::from(id)]);
        changed |= block.instructions.len() != before;
    }
    changed
}

fn mark_live(operand: Operand, live: &mut [bool], worklist: &mut Vec<InstId>) {
    if let Operand::Instruction(id) = operand {
        let marked = &mut live[usize::from(id)];
        if !*marked {
            *marked = true;
            worklist.push(id);
        }
    }
}
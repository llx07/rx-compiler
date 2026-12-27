use crate::ir::{
    BasicBlock, BlockId, Function, FunctionBody, InstId, InstructionKind, Module, Operand,
    Terminator,
};

const MAX_BLOCKS: usize = 8;
const MAX_INSTRUCTIONS: usize = 128;
const MAX_ALLOCA_BYTES: u32 = 256;

/// 在 UCE 之后、Mem2Reg 之前执行，返回是否改写了调用点。
pub(super) fn run(module: &mut Module) -> bool {
    // 固定本轮候选集合，避免函数遍历顺序影响内联结果。
    let candidates: Vec<_> = module
        .functions
        .iter()
        .map(|function| is_candidate(module, function))
        .collect();
    let mut changed = false;
    for index in 0..module.functions.len() {
        let Some(mut caller) = module.functions[index].body.take() else {
            continue;
        };
        let mut sites = Vec::new();
        for (block, data) in caller.blocks.iter().enumerate() {
            // 从后往前拆块，保证尚未处理的调用点仍在原块中。
            for &id in data.instructions.iter().rev() {
                if let InstructionKind::Call { function, .. } =
                    &caller.instructions[usize::from(id)].kind
                    && candidates[function.0 as usize]
                {
                    sites.push((BlockId(block as u32), id, *function));
                }
            }
        }
        for (block, call, function) in sites {
            let callee = module.functions[function.0 as usize].body.as_ref().unwrap();
            inline_call(&mut caller, block, call, callee);
            changed = true;
        }
        module.functions[index].body = Some(caller);
    }
    changed
}

// 是叶子函数，指令数不超过 MAX_INSTRUCTIONS，基本块数量不超过 MAX_BLOCKS
// 单次分配内存最多 MAX_ALLOCA_BYTES，只有单出口
fn is_candidate(module: &Module, function: &Function) -> bool {
    let Some(body) = &function.body else {
        return false;
    };
    if body.blocks.len() > MAX_BLOCKS {
        return false;
    }

    let mut returns = 0;
    let mut instructions = 0;
    for block in &body.blocks {
        // 只统计仍在基本块中的指令和每个块的终结指令。
        instructions += block.instructions.len() + 1;
        if instructions > MAX_INSTRUCTIONS {
            return false;
        }
        if matches!(block.terminator, Some(Terminator::Ret(_))) {
            returns += 1;
        }
        for &id in &block.instructions {
            match &body.instructions[usize::from(id)].kind {
                InstructionKind::Call { .. } => return false,
                InstructionKind::Alloca { ty } if module.size_of(ty) > MAX_ALLOCA_BYTES => {
                    return false;
                }
                _ => {}
            }
        }
    }
    returns == 1
}

/// 追加单出口函数体，返回新入口、返回块和返回值，保留原来的 ret。
fn clone_callee(
    caller: &mut FunctionBody,
    callee: &FunctionBody,
    args: &[Operand],
) -> (BlockId, BlockId, Operand) {
    let inst_offset = caller.instructions.len() as u32;
    let block_offset = caller.blocks.len() as u32;
    let remap_operand = |operand: &mut Operand| match operand {
        Operand::Parameter(index) => *operand = args[*index as usize],
        Operand::Instruction(id) => id.0 += inst_offset,
        Operand::Constant(_) | Operand::Void => {}
    };

    // 保留指令表中的空洞，使所有指令编号都能使用同一偏移量。
    caller.instructions.extend_from_slice(&callee.instructions);
    for inst in &mut caller.instructions[inst_offset as usize..] {
        inst.kind.for_each_operand_mut(remap_operand);
        if let InstructionKind::Phi { incoming, .. } = &mut inst.kind {
            for (pred, _) in incoming {
                pred.0 += block_offset;
            }
        }
    }

    let mut exit = None;
    for mut block in callee.blocks.iter().cloned() {
        for id in &mut block.instructions {
            id.0 += inst_offset;
        }
        let term = block.terminator.as_mut().expect("基本块必须有终结指令");
        term.for_each_operand_mut(remap_operand);
        term.for_each_successor_mut(|target| target.0 += block_offset);
        if let Terminator::Ret(value) = term {
            exit = Some((BlockId(caller.blocks.len() as u32), *value));
        }
        caller.blocks.push(block);
    }
    let (exit, value) = exit.expect("内联候选函数必须有返回出口");
    (BlockId(block_offset), exit, value)
}

/// 在 Mem2Reg 前内联一个调用点，此时调用方还没有 phi。
fn inline_call(caller: &mut FunctionBody, block: BlockId, call: InstId, callee: &FunctionBody) {
    let InstructionKind::Call { args, .. } = &caller.instructions[usize::from(call)].kind else {
        unreachable!("内联位置必须是调用指令");
    };
    let args = args.clone();
    let (entry, exit, value) = clone_callee(caller, callee, &args);

    // 将调用后的指令和原终结指令移入续接块。
    let continuation = BlockId(caller.blocks.len() as u32);
    let site = &mut caller.blocks[usize::from(block)];
    let index = site.instructions.iter().position(|&id| id == call).unwrap();
    let instructions = site.instructions.split_off(index + 1);
    site.instructions.pop();
    let terminator = site.terminator.replace(Terminator::Br(entry));
    caller.blocks.push(BasicBlock {
        instructions,
        terminator,
    });
    caller.blocks[usize::from(exit)].terminator = Some(Terminator::Br(continuation));

    // 仅将栈分配移到调用方入口，初始化仍在原调用点执行。
    let (original, cloned) = caller.blocks.split_at_mut(usize::from(entry));
    let allocas = cloned[0].instructions.extract_if(.., |id| {
        matches!(
            caller.instructions[usize::from(*id)].kind,
            InstructionKind::Alloca { .. }
        )
    });
    original[0].instructions.splice(..0, allocas);

    if value != Operand::Void {
        replace_uses(caller, call, value);
    }
}

fn replace_uses(body: &mut FunctionBody, call: InstId, value: Operand) {
    let replace = |operand: &mut Operand| {
        if *operand == Operand::Instruction(call) {
            *operand = value;
        }
    };
    for block in &mut body.blocks {
        for &id in &block.instructions {
            body.instructions[usize::from(id)]
                .kind
                .for_each_operand_mut(replace);
        }
        block
            .terminator
            .as_mut()
            .unwrap()
            .for_each_operand_mut(replace);
    }
}

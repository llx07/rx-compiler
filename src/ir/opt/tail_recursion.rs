use crate::ir::{
    BlockId, FunctionBody, FunctionId, InstructionKind, IrTy, Operand, Signature, Terminator,
};

pub(super) fn run(body: &mut FunctionBody, id: FunctionId, signature: &Signature) {
    // 保守排除聚合或有分配栈槽的函数
    if signature.result.is_aggregate()
        || signature.params.iter().any(IrTy::is_aggregate)
        || body.blocks[0].instructions.iter().any(|&inst| {
            matches!(
                body.instructions[usize::from(inst)].kind,
                InstructionKind::Alloca { .. }
            )
        })
    {
        return;
    }

    // 找到所有的尾调用点
    let mut tails = Vec::new();
    for (index, block) in body.blocks.iter().enumerate() {
        if let Some(Terminator::Ret(value)) = block.terminator
            && let Some(&call) = block.instructions.last()
            && (value == Operand::Instruction(call) || value == Operand::Void)
            && let InstructionKind::Call { function, args } =
                &mut body.instructions[usize::from(call)].kind
            && *function == id
        {
            tails.push((BlockId(index as u32), std::mem::take(args)));
        }
    }
    if tails.is_empty() {
        return;
    }

    let header = body.split_entry();
    let mut inputs = vec![Vec::new(); signature.params.len()];
    for (pred, args) in tails {
        let pred = if pred == BlockId(0) { header } else { pred };
        let block = &mut body.blocks[usize::from(pred)];
        block.instructions.pop(); // 删除 call
        block.terminator = Some(Terminator::Br(header)); // 跳转回 header
        for (incoming, arg) in inputs.iter_mut().zip(args) {
            incoming.push((pred, arg));
        }
    }

    let phis: Vec<_> = signature
        .params
        .iter()
        .zip(inputs)
        .map(|(ty, incoming)| body.insert_phi(header, ty.clone(), incoming))
        .collect();
    let replace = |operand: &mut Operand| {
        if let Operand::Parameter(index) = *operand {
            *operand = Operand::Instruction(phis[index as usize]);
        }
    };
    for block in &mut body.blocks {
        for &inst in &block.instructions {
            body.instructions[usize::from(inst)]
                .kind
                .for_each_operand_mut(replace);
        }
        block
            .terminator
            .as_mut()
            .unwrap()
            .for_each_operand_mut(replace);
    }

    // 最后补充无需替换的初始值
    for (index, phi) in phis.into_iter().enumerate() {
        let InstructionKind::Phi { incoming, .. } = &mut body.instructions[usize::from(phi)].kind
        else {
            unreachable!()
        };
        incoming.push((BlockId(0), Operand::Parameter(index as u32)));
    }
}

use crate::ir::{FunctionBody, InstId, Instruction, InstructionKind, IrTy, Operand, StructDef};

/// 仅展开至少一端能被 SROA 拆分的复制，同一次读取的所有写入共享快照。
pub(super) fn run(body: &mut FunctionBody, structs: &[StructDef]) {
    let users = super::collect_users(body);
    let mut copies = vec![false; body.instructions.len()];
    let mut groups = Vec::new();

    'loads: for &id in body.blocks.iter().flat_map(|block| &block.instructions) {
        let InstructionKind::Load {
            ty: ty @ IrTy::Struct(_),
            ptr,
        } = &body.instructions[usize::from(id)].kind
        else {
            continue;
        };
        let mut accesses = vec![(id, *ptr)];
        for &user in &users[usize::from(id)] {
            let Some(store) = user else { continue 'loads };
            let InstructionKind::Store {
                ty: dest,
                value,
                ptr,
            } = &body.instructions[usize::from(store)].kind
            else {
                continue 'loads;
            };
            if dest != ty || *value != Operand::Instruction(id) {
                continue 'loads;
            }
            accesses.push((store, *ptr));
        }
        for &(access, _) in &accesses {
            copies[usize::from(access)] = true;
        }
        groups.push((ty.clone(), accesses));
    }
    if groups.is_empty() {
        return;
    }

    let mut eligible = vec![false; copies.len()];
    for candidate in super::analyze(body, structs, &copies) {
        eligible[usize::from(candidate.root)] = true;
        for (id, _) in candidate.addresses {
            eligible[usize::from(id)] = true;
        }
    }
    let mut edits = vec![Vec::new(); copies.len()];
    // 对于 id 生成一个替换指令
    let mut emit = |id: InstId, kind, result_ty| {
        let new = InstId(body.instructions.len() as u32);
        body.instructions.push(Instruction { kind, result_ty });
        edits[usize::from(id)].push(new);
        Operand::Instruction(new)
    };

    for (ty, accesses) in groups {
        if accesses
            .iter()
            .any(|&(_, ptr)| matches!(ptr, Operand::Instruction(id) if eligible[usize::from(id)]))
        {
            expand(structs, &ty, &accesses, &mut emit);
        }
    }

    // 分别在原位置替换 Load 和 Store，保留读取时的值。
    for block in &mut body.blocks {
        if block
            .instructions
            .iter()
            .any(|&id| !edits[usize::from(id)].is_empty())
        {
            block.instructions = block
                .instructions
                .iter()
                .flat_map(|id| {
                    let replacement = &edits[usize::from(*id)];
                    if replacement.is_empty() {
                        std::slice::from_ref(id)
                    } else {
                        replacement.as_slice()
                    }
                })
                .copied()
                .collect();
        }
    }
}

fn expand(
    structs: &[StructDef],
    ty: &IrTy,
    accesses: &[(InstId, Operand)],
    emit: &mut impl FnMut(InstId, InstructionKind, Option<IrTy>) -> Operand,
) {
    if let IrTy::Struct(id) = ty { // 聚合值，生成 gep
        let fields = structs[u32::from(*id) as usize].fields.as_ref().unwrap();
        for (i, field) in fields.iter().enumerate() {
            let mut children = Vec::with_capacity(accesses.len());
            for &(id, ptr) in accesses {
                let gep = InstructionKind::GetElementPtr {
                    source_ty: ty.clone(),
                    ptr,
                    indices: vec![Operand::const_i32(0), Operand::const_i32(i as u32)],
                };
                children.push((id, emit(id, gep, Some(IrTy::Ptr))));
            }
            expand(structs, field, &children, emit);
        }
    } else { // 标量，生成 load/store
        let (load, ptr) = accesses[0];
        let read = InstructionKind::Load {
            ty: ty.clone(),
            ptr,
        };
        let value = emit(load, read, Some(ty.clone()));
        for &(store, ptr) in &accesses[1..] {
            let write = InstructionKind::Store {
                ty: ty.clone(),
                ptr,
                value,
            };
            emit(store, write, None);
        }
    }
}

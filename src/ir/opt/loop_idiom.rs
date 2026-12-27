use super::{
    dom::DomInfo,
    loops::{NaturalLoop, find_loops},
};
use crate::ir::{
    BinaryOp, BlockId, Constant, FunctionBody, FunctionId, InstId, Instruction, InstructionKind,
    IntPredicate, IrTy, Operand, StructId, Terminator,
};

pub(super) struct CountedLoop {
    pub header: BlockId,
    /// 循环头唯一的环外前驱，可以有其他后继。
    pub preheader: BlockId,
    pub latch: BlockId,
    pub exit: BlockId,
    pub induction: Operand,
    pub increment: InstId,
    pub start: Operand,
    pub bound: Operand,
    pub predicate: IntPredicate,
}

pub(super) fn run(
    body: &mut FunctionBody,
    memset: FunctionId,
    memmove: FunctionId,
    vec_struct: StructId,
) -> bool {
    let dom = DomInfo::new(body);
    for loop_ in find_loops(body, &dom) {
        let Some(counted) = match_counted_loop(body, &loop_, &dom) else {
            continue;
        };
        let latch = &body.blocks[usize::from(counted.latch)];
        if counted.predicate != IntPredicate::Ult
            || loop_.blocks.len() != 2
            || !matches!(latch.terminator, Some(Terminator::Br(target)) if target == counted.header)
        {
            continue;
        }
        let instructions = &latch.instructions;
        let idiom = match_fill(body, &counted, instructions)
            .or_else(|| match_copy(body, &counted, instructions, vec_struct));
        if let Some(idiom) = idiom {
            rewrite_loop(body, &counted, idiom, memset, memmove);
            return true;
        }
    }
    false
}

/// 识别具有如下控制流结构的计数循环：
///
///             +--------------------------+
///             |        preheader         |
///             |        br header         |
///             +------------+-------------+
///                          |
///                          v
///      .---------------------------------------.
///      :      +--------------------------+     :
///      :      |          header          |<--+ :
///      :      | i = phi(start, next)     |   | :
///      :      | cmp = icmp ult i, bound  |   | :
///      :      | condbr cmp               |   | :
///      :      +-----+--------------+-----+   | :
///      :            |              |         | :
///      :      false |              | true    | :
///      :            |              v         | :
///      :            |   +------------------+ | :
///      :            |   |    body_entry    | | :
///      :            |   |       ...        | | :
///      :            |   +--------+---------+ | :
///      :            |            |           | :
///      :            |            v           | :
///      :            |   +------------------+ | :
///      :            |   |      latch       | | :
///      :            |   | next = add i, 1  | | :
///      :            |   | br header        |-+ :
///      :            |   +------------------+   :
///      '------------|-------------Natural Loop-'
///                   v
///             +----------+
///             |   exit   |
///             +----------+
pub(super) fn match_counted_loop(
    body: &FunctionBody,
    loop_: &NaturalLoop,
    dom: &DomInfo,
) -> Option<CountedLoop> {
    let header = loop_.header;
    let header_block = &body.blocks[usize::from(header)];
    let &[phi, compare] = header_block.instructions.as_slice() else {
        return None;
    };
    let induction = Operand::Instruction(phi);
    let Some(Terminator::CondBr {
        condition,
        then_block: body_entry,
        else_block: exit,
    }) = header_block.terminator
    else {
        return None;
    };
    let InstructionKind::ICmp {
        predicate: predicate @ (IntPredicate::Ult | IntPredicate::Ule),
        lhs,
        rhs: bound,
    } = body.instructions[usize::from(compare)].kind
    else {
        return None;
    };
    if lhs != induction || condition != Operand::Instruction(compare) {
        return None;
    }

    let &[first, second] = dom.preds(header) else {
        return None;
    };
    let (preheader, latch) = match (dom.dominates(header, first), dom.dominates(header, second)) {
        (false, true) => (first, second),
        (true, false) => (second, first),
        _ => return None,
    };

    let InstructionKind::Phi {
        ty: IrTy::I32,
        ref incoming,
    } = body.instructions[usize::from(phi)].kind
    else {
        return None;
    };
    let &[(a, first), (b, second)] = incoming.as_slice() else {
        return None;
    };
    let (start, next) = match (a, b) {
        edges if edges == (preheader, latch) => (first, second),
        edges if edges == (latch, preheader) => (second, first),
        _ => return None,
    };
    let Operand::Instruction(increment) = next else {
        return None;
    };
    let InstructionKind::Binary {
        op: BinaryOp::Add,
        lhs,
        rhs,
    } = body.instructions[usize::from(increment)].kind
    else {
        return None;
    };
    let one = Operand::const_i32(1);
    if !body.blocks[usize::from(latch)]
        .instructions
        .contains(&increment)
        || ((lhs, rhs) != (induction, one) && (lhs, rhs) != (one, induction))
    {
        return None;
    }

    let mut members = vec![false; body.blocks.len()];
    let mut local_defs = vec![false; body.instructions.len()];
    for &block in &loop_.blocks {
        members[usize::from(block)] = true;
        for &id in &body.blocks[usize::from(block)].instructions {
            local_defs[usize::from(id)] = true;
        }
    }
    let is_member = |block: BlockId| members[usize::from(block)];
    let is_local = |op| matches!(op, Operand::Instruction(id) if local_defs[usize::from(id)]);
    if !is_member(body_entry) || is_member(exit) || is_local(start) || is_local(bound) {
        return None;
    }

    // 循环必须只有一个入口和一个出口
    for &block in &loop_.blocks {
        if block == header {
            continue;
        }
        let terminator = body.blocks[usize::from(block)].terminator.as_ref()?;
        if matches!(terminator, Terminator::Ret(_))
            || terminator.successors().any(|succ| !is_member(succ))
            || dom.preds(block).iter().any(|&pred| !is_member(pred))
        {
            return None;
        }
    }

    // 循环内定义的 SSA 值不能在循环外使用
    for (block, &member) in body.blocks.iter().zip(&members) {
        if member {
            continue;
        }
        let mut has_live_out = false;
        let mut check_use = |op| has_live_out |= is_local(op);
        for &id in &block.instructions {
            body.instructions[usize::from(id)]
                .kind
                .for_each_operand(&mut check_use);
        }
        block.terminator.as_ref()?.for_each_operand(check_use);
        if has_live_out {
            return None;
        }
    }

    // 保留原谓词，匹配 <= 本身不保证归纳变量不会回绕。
    Some(CountedLoop {
        header,
        preheader,
        latch,
        exit,
        induction,
        increment,
        start,
        bound,
        predicate,
    })
}

enum MemoryIdiom {
    Fill {
        dst: InstId,
        byte: u32,
        element_size: u32,
    },
    Copy {
        src: [InstId; 3],
        dst: [InstId; 3],
    },
}

fn match_fill(
    body: &FunctionBody,
    counted: &CountedLoop,
    instructions: &[InstId],
) -> Option<MemoryIdiom> {
    if instructions.len() != 3 {
        return None;
    }

    let kind = |id: InstId| &body.instructions[usize::from(id)].kind;
    let mut instructions = instructions
        .iter()
        .copied()
        .filter(|&id| id != counted.increment);
    let address = instructions.next()?;
    let store = instructions.next()?;
    let InstructionKind::Store { ty, value, ptr } = kind(store) else {
        return None;
    };
    if *ptr != Operand::Instruction(address) {
        return None;
    }
    let (byte, element_size) = match (ty, *value) {
        (IrTy::I1, Operand::Constant(Constant::I1(value))) => (u32::from(value), 1),
        (IrTy::I32, Operand::Constant(Constant::I32(value))) => {
            let byte = value & 0xff;
            if value != byte * 0x0101_0101 {
                return None;
            }
            (byte, 4)
        }
        _ => return None,
    };

    let InstructionKind::GetElementPtr {
        source_ty, indices, ..
    } = kind(address)
    else {
        return None;
    };
    let zero = Operand::const_i32(0);
    match (source_ty, indices.as_slice()) {
        (_, [index]) if source_ty == ty && *index == counted.induction => {}
        (IrTy::Array { element, .. }, [first, index])
            if element.as_ref() == ty && *first == zero && *index == counted.induction => {}
        _ => return None,
    }

    Some(MemoryIdiom::Fill {
        dst: address,
        byte,
        element_size,
    })
}

fn match_copy(
    body: &FunctionBody,
    counted: &CountedLoop,
    instructions: &[InstId],
    vec_struct: StructId,
) -> Option<MemoryIdiom> {
    let &[
        src_field,
        src_data,
        src,
        load,
        dst_field,
        dst_data,
        dst,
        store,
        increment,
    ] = instructions
    else {
        return None;
    };

    let kind = |id: InstId| &body.instructions[usize::from(id)].kind;
    let zero = Operand::const_i32(0);

    let is_vec_element = |field, data, address| {
        matches!(kind(field), InstructionKind::GetElementPtr {
            source_ty: IrTy::Struct(id), ptr, indices,
        } if *id == vec_struct && indices == &[zero, zero]
            && !matches!(ptr, Operand::Instruction(id) if instructions.contains(id)))
            && matches!(kind(data), InstructionKind::Load { ty: IrTy::Ptr, ptr }
                if *ptr == Operand::Instruction(field))
            && matches!(kind(address), InstructionKind::GetElementPtr {
                source_ty: IrTy::I32, ptr, indices,
            } if *ptr == Operand::Instruction(data) && indices == &[counted.induction])
    };

    if increment != counted.increment
        || !is_vec_element(src_field, src_data, src)
        || !is_vec_element(dst_field, dst_data, dst)
        || !matches!(kind(load), InstructionKind::Load { ty: IrTy::I32, ptr }
            if *ptr == Operand::Instruction(src))
        || !matches!(kind(store), InstructionKind::Store { ty: IrTy::I32, value, ptr }
            if *value == Operand::Instruction(load) && *ptr == Operand::Instruction(dst))
    {
        return None;
    }

    Some(MemoryIdiom::Copy {
        src: [src_field, src_data, src],
        dst: [dst_field, dst_data, dst],
    })
}

fn rewrite_loop(
    body: &mut FunctionBody,
    counted: &CountedLoop,
    idiom: MemoryIdiom,
    memset: FunctionId,
    memmove: FunctionId,
) {
    let header = &mut body.blocks[usize::from(counted.header)];
    let compare = header.instructions[1];

    // 修改 header
    header.instructions.remove(0);
    body.instructions[usize::from(compare)].kind = InstructionKind::ICmp {
        predicate: counted.predicate,
        lhs: counted.start,
        rhs: counted.bound,
    };

    let (function, dst, source, element_size, instructions) = match idiom {
        MemoryIdiom::Fill {
            dst,
            byte,
            element_size,
        } => (
            memset,
            dst,
            Operand::const_i32(byte),
            element_size,
            vec![dst],
        ),
        MemoryIdiom::Copy { src, dst } => {
            let [.., src_addr] = src;
            let [.., dst_addr] = dst;
            (
                memmove,
                dst_addr,
                Operand::Instruction(src_addr),
                4,
                [src, dst].concat(),
            )
        }
    };

    // 填充只改目标地址，拷贝同时改源地址。
    for operand in [Operand::Instruction(dst), source] {
        let Operand::Instruction(address) = operand else {
            continue;
        };
        let InstructionKind::GetElementPtr { indices, .. } =
            &mut body.instructions[usize::from(address)].kind
        else {
            unreachable!();
        };
        *indices.last_mut().unwrap() = counted.start;
    }

    let latch = &mut body.blocks[usize::from(counted.latch)];
    latch.instructions = instructions;
    latch.terminator = None;

    // 往 latch 块末尾加入函数
    let mut append = |kind, ty| {
        Operand::Instruction(body.append_instruction(
            counted.latch,
            Instruction {
                kind,
                result_ty: Some(ty),
            },
        ))
    };

    let count = append(
        InstructionKind::Binary {
            op: BinaryOp::Sub,
            lhs: counted.bound,
            rhs: counted.start,
        },
        IrTy::I32,
    );
    let bytes = if element_size == 1 {
        count
    } else {
        append(
            InstructionKind::Binary {
                op: BinaryOp::Mul,
                lhs: count,
                rhs: Operand::const_i32(element_size),
            },
            IrTy::I32,
        )
    };
    append(
        InstructionKind::Call {
            function,
            args: vec![Operand::Instruction(dst), source, bytes],
        },
        IrTy::Ptr,
    );
    body.blocks[usize::from(counted.latch)].terminator = Some(Terminator::Br(counted.exit));

    // 对于 exit 块中的每个 phi，都复用 header 的结果
    body.blocks[usize::from(counted.exit)].for_each_phi_incoming_mut(
        &mut body.instructions,
        |incoming| {
            let &(_, value) = incoming
                .iter()
                .find(|&&(pred, _)| pred == counted.header)
                .unwrap();
            incoming.push((counted.latch, value));
        },
    );
}

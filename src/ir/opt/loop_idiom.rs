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

pub(super) struct Runtime {
    pub memset: FunctionId,
    pub memmove: FunctionId,
    pub vec_grow: FunctionId,
    pub vec_new: FunctionId,
    pub vec_struct: StructId,
}

pub(super) fn run(body: &mut FunctionBody, runtime: &Runtime) -> bool {
    let dom = DomInfo::new(body);
    for loop_ in find_loops(body, &dom) {
        let Some(counted) = match_counted_loop(body, &loop_, &dom) else {
            continue;
        };
        let latch = &body.blocks[usize::from(counted.latch)];
        if !matches!(latch.terminator, Some(Terminator::Br(target)) if target == counted.header) {
            continue;
        }
        let instructions = &latch.instructions;
        let idiom = match loop_.blocks.len() {
            2 if counted.predicate == IntPredicate::Ult => match_fill(body, &counted, instructions)
                .or_else(|| match_copy(body, &counted, instructions, runtime.vec_struct)),
            4 if counted.start == Operand::const_i32(0) => match_vec_init(body, &counted, runtime),
            _ => continue,
        };
        if let Some(idiom) = idiom {
            rewrite_loop(body, &counted, idiom, runtime);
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
    VecInit {
        vec: Operand,
        data_ptr: InstId,
        byte: u32,
        element_size: u32,
    },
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
    let (byte, element_size) = fill_value(ty, *value)?;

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

fn fill_value(ty: &IrTy, value: Operand) -> Option<(u32, u32)> {
    Some(match (ty, value) {
        (IrTy::I1, Operand::Constant(Constant::I1(value))) => (u32::from(value), 1),
        (IrTy::I32, Operand::Constant(Constant::I32(value))) => {
            let byte = value & 0xff;
            if value != byte * 0x0101_0101 {
                return None;
            }
            (byte, 4)
        }
        _ => return None,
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


fn match_vec_init(
    body: &FunctionBody,
    counted: &CountedLoop,
    runtime: &Runtime,
) -> Option<MemoryIdiom> {
    use InstructionKind::*;
    use Operand::Instruction as inst;
    let int = Operand::const_i32;

    let block = |id: BlockId| &body.blocks[usize::from(id)];
    let kind = |id: InstId| &body.instructions[usize::from(id)].kind;
    let Terminator::CondBr {
        then_block: check, ..
    } = block(counted.header).terminator.as_ref()?
    else {
        return None;
    };
    let Terminator::CondBr {
        condition,
        then_block: grow,
        else_block,
    } = block(*check).terminator.as_ref()?
    else {
        return None;
    };
    let &[data, len, cap, n, capacity, full] = block(*check).instructions.as_slice() else {
        return None;
    };
    let &[call] = block(*grow).instructions.as_slice() else {
        return None;
    };
    let &[buf, slot, store, next, update, inc] = block(counted.latch).instructions.as_slice()
    else {
        return None;
    };
    let Store { ty, value, ptr } = kind(store) else {
        return None;
    };
    let (byte, element_size) = fill_value(ty, *value)?;
    let Call { function, args } = kind(call) else {
        return None;
    };
    let &[vec, size] = args.as_slice() else {
        return None;
    };
    let field = |id, index| {
        matches!(kind(id), GetElementPtr {
            source_ty: IrTy::Struct(s), ptr, indices,
        } if *s == runtime.vec_struct && *ptr == vec && indices == &[int(0), int(index)])
    };

    // 前置块末尾必须刚好将同一个 Vec 初始化为空。
    let &[
        ..,
        data_ptr,
        init_data,
        len_ptr,
        init_len,
        cap_ptr,
        init_cap,
    ] = block(counted.preheader).instructions.as_slice()
    else {
        return None;
    };
    let stores = |id, addr, val| {
        matches!(kind(id), Store { ptr, value, .. }
            if *ptr == inst(addr) && *value == val)
    };
    if !field(data_ptr, 0)
        || !stores(init_data, data_ptr, Operand::Constant(Constant::Null))
        || !field(len_ptr, 1)
        || !stores(init_len, len_ptr, int(0))
        || !field(cap_ptr, 2)
        || !stores(init_cap, cap_ptr, int(0))
    {
        return None;
    }

    // 只接受一次标准 push，满容量时扩容，两条路径都在回边块追加元素。
    if *else_block != counted.latch
        || *condition != inst(full)
        || !field(data, 0)
        || !field(len, 1)
        || !field(cap, 2)
        || !matches!(kind(n), Load { ty: IrTy::I32, ptr } if *ptr == inst(len))
        || !matches!(kind(capacity), Load { ty: IrTy::I32, ptr } if *ptr == inst(cap))
        || !matches!(kind(full), ICmp { predicate: IntPredicate::Eq, lhs, rhs }
            if *lhs == inst(n) && *rhs == inst(capacity))
        || *function != runtime.vec_grow
        || size != int(element_size)
        || !matches!(block(*grow).terminator, Some(Terminator::Br(b)) if b == counted.latch)
    {
        return None;
    }
    if !matches!(kind(buf), Load { ty: IrTy::Ptr, ptr } if *ptr == inst(data))
        || !matches!(kind(slot), GetElementPtr { source_ty, ptr, indices }
            if source_ty == ty && *ptr == inst(buf) && indices == &[inst(n)])
        || *ptr != inst(slot)
        || !matches!(kind(next), Binary { op: BinaryOp::Add, lhs, rhs }
            if *lhs == inst(n) && *rhs == int(1))
        || !stores(update, len, inst(next))
        || inc != counted.increment
    {
        return None;
    }
    Some(MemoryIdiom::VecInit {
        vec,
        data_ptr,
        byte,
        element_size,
    })
}

fn rewrite_loop(
    body: &mut FunctionBody,
    counted: &CountedLoop,
    idiom: MemoryIdiom,
    runtime: &Runtime,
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

    let mut set_start = |address: InstId| {
        let InstructionKind::GetElementPtr { indices, .. } =
            &mut body.instructions[usize::from(address)].kind
        else {
            unreachable!();
        };
        *indices.last_mut().unwrap() = counted.start;
    };
    let (function, dst, source, element_size, instructions) = match idiom {
        MemoryIdiom::VecInit {
            data_ptr,
            byte,
            element_size,
            ..
        } => {
            let Some(Terminator::CondBr { then_block, .. }) = &mut header.terminator else {
                unreachable!();
            };
            // 把 header 直接接入 latch
            *then_block = counted.latch;
            (
                runtime.memset,
                data_ptr,
                Operand::const_i32(byte),
                element_size,
                vec![],
            )
        }
        MemoryIdiom::Fill {
            dst,
            byte,
            element_size,
        } => {
            set_start(dst);
            (
                runtime.memset,
                dst,
                Operand::const_i32(byte),
                element_size,
                vec![dst],
            )
        }
        MemoryIdiom::Copy { src, dst } => {
            let [.., src_addr] = src;
            let [.., dst_addr] = dst;
            set_start(src_addr);
            set_start(dst_addr);
            (
                runtime.memmove,
                dst_addr,
                Operand::Instruction(src_addr),
                4,
                [src, dst].concat(),
            )
        }
    };

    let latch = &mut body.blocks[usize::from(counted.latch)];
    latch.instructions = instructions;
    latch.terminator = None;

    // 往 latch 块末尾加入函数
    let mut append = |kind, ty| {
        Operand::Instruction(body.append_instruction(
            counted.latch,
            Instruction {
                kind,
                result_ty: (ty != IrTy::Void).then_some(ty),
            },
        ))
    };

    // 闭区间只用于空 Vec 逐个追加，保证起点为 0
    let (op, rhs) = if counted.predicate == IntPredicate::Ule {
        (BinaryOp::Add, Operand::const_i32(1))
    } else {
        (BinaryOp::Sub, counted.start)
    };
    let count = append(
        InstructionKind::Binary {
            op,
            lhs: counted.bound,
            rhs,
        },
        IrTy::I32,
    );
    let mut dst = Operand::Instruction(dst);

    // 初始化 vec
    if let MemoryIdiom::VecInit { vec, .. } = idiom {
        append(
            InstructionKind::Call {
                function: runtime.vec_new,
                args: vec![vec, count, Operand::const_i32(element_size)],
            },
            IrTy::Void,
        );
        dst = append( // 重新读取 data 指针
            InstructionKind::Load {
                ty: IrTy::Ptr,
                ptr: dst,
            },
            IrTy::Ptr,
        );
    }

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
            args: vec![dst, source, bytes],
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

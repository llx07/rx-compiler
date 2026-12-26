use std::collections::BTreeMap;

use crate::ir;

use super::mir;

type Operand = mir::Operand<mir::VReg>;
type Address = mir::Address<mir::VReg>;
type Insts = Vec<mir::Instruction<mir::VReg>>;
type PhiCopy = (mir::VReg, Operand);

/// 按模块顺序将有函数体的 IR 函数转换为虚拟寄存器函数。
pub fn lower_module(module: &ir::Module) -> Vec<mir::VirtualFunction> {
    module
        .functions
        .iter()
        .filter(|function| function.body.is_some())
        .map(|function| FunctionLowerer::new(module, function).lower())
        .collect()
}

struct FunctionLowerer<'a> {
    module: &'a ir::Module,
    function: &'a ir::Function,
    params: Vec<mir::VReg>,
    values: Vec<Option<Operand>>,
    /// 通过首个隐藏参数接收的聚合返回地址。
    agg_return_addr: Option<mir::VReg>,
    next_vreg: u32,
    stack_frame: mir::StackFrame,
}

impl<'a> FunctionLowerer<'a> {
    fn new(module: &'a ir::Module, function: &'a ir::Function) -> Self {
        Self {
            module,
            function,
            params: Vec::new(),
            values: Vec::new(),
            agg_return_addr: None,
            next_vreg: 0,
            stack_frame: mir::StackFrame::default(),
        }
    }

    fn lower(mut self) -> mir::VirtualFunction {
        let function = self.function;
        let body = function.body.as_ref().expect("IR 函数必须有函数体");
        self.prepare_values(body);

        let mut blocks = body
            .blocks
            .iter()
            .map(|block| self.lower_block(block))
            .collect();
        self.lower_phis(body, &mut blocks);

        mir::VirtualFunction {
            name: function.name.clone(),
            params: self
                .agg_return_addr
                .into_iter()
                .chain(self.params)
                .collect(),
            stack_frame: self.stack_frame,
            blocks,
        }
    }

    /// 在遍历基本块前分配参数和指令结果的位置，并将 Alloca 绑定到栈槽。
    fn prepare_values(&mut self, body: &ir::FunctionBody) {
        let signature = &self.function.signature;
        self.agg_return_addr = signature.result.is_aggregate().then(|| self.alloc_vreg());
        self.params = signature.params.iter().map(|_| self.alloc_vreg()).collect();

        self.values.resize(body.instructions.len(), None);
        // 优化可能从基本块移除指令，同时保留其在指令表中的编号。
        for &id in body.blocks.iter().flat_map(|block| &block.instructions) {
            let index = usize::from(id);
            let inst = &body.instructions[index];
            self.values[index] = match (&inst.kind, inst.result_ty()) {
                (ir::InstructionKind::Alloca { ty }, _) => {
                    Some(Operand::StackAddr(self.alloc_stack_slot(ty)))
                }
                (_, None) => None,
                (_, Some(ty)) if ty.is_aggregate() => {
                    Some(Operand::StackAddr(self.alloc_stack_slot(ty)))
                }
                (_, Some(_)) => Some(Operand::Location(self.alloc_vreg())),
            };
        }
    }

    fn lower_block(&mut self, block: &ir::BasicBlock) -> mir::BasicBlock<mir::VReg> {
        let mut instructions = Vec::new();
        for &id in &block.instructions {
            self.lower_inst(id, &mut instructions);
        }

        let term = block.terminator.as_ref().expect("IR 基本块必须有终结指令");
        let terminator = self.lower_terminator(term, &mut instructions);
        mir::BasicBlock {
            instructions,
            terminator,
        }
    }

    fn lower_inst(&mut self, id: ir::InstId, out: &mut Insts) {
        use ir::InstructionKind;

        let body = self.function.body.as_ref().expect("IR 函数必须有函数体");
        let index = usize::from(id);
        let dst = self.values[index];
        let dst_reg = || match dst {
            Some(Operand::Location(reg)) => reg,
            _ => unreachable!("指令结果必须位于虚拟寄存器中"),
        };

        match &body.instructions[index].kind {
            InstructionKind::Phi { .. } | InstructionKind::Alloca { .. } => {}
            InstructionKind::Load { ty, ptr } => {
                self.lower_load(dst.expect("Load 必须有结果"), ty, *ptr, out);
            }
            InstructionKind::Store { ty, value, ptr } => {
                self.lower_store(ty, *value, *ptr, out);
            }
            InstructionKind::GetElementPtr {
                source_ty,
                ptr,
                indices,
            } => self.lower_gep(dst_reg(), source_ty, *ptr, indices, out),
            InstructionKind::Binary { op, lhs, rhs } => {
                self.lower_binary(dst_reg(), *op, *lhs, *rhs, out);
            }
            InstructionKind::ICmp {
                predicate,
                lhs,
                rhs,
            } => self.lower_icmp(dst_reg(), *predicate, *lhs, *rhs, out),
            InstructionKind::ZExt { value, .. } => {
                // i1 在虚拟寄存器中已经表示为 0 或 1。
                let src = self.lower_ir_operand(*value);
                out.push(mir::Instruction::Copy {
                    dst: dst_reg(),
                    src,
                });
            }
            InstructionKind::Call { function, args } => self.lower_call(dst, *function, args, out),
        }
    }

    fn lower_terminator(
        &mut self,
        term: &ir::Terminator,
        out: &mut Insts,
    ) -> mir::Terminator<mir::VReg> {
        match *term {
            ir::Terminator::Br(target) => mir::Terminator::Br(target),
            ir::Terminator::CondBr {
                condition,
                then_block,
                else_block,
            } => {
                let condition = self.lower_ir_operand(condition);
                let reg = self.materialize(condition, out);
                mir::Terminator::CondBr {
                    condition: mir::Condition::NonZero(reg),
                    then_block,
                    else_block,
                }
            }
            ir::Terminator::Ret(ir::Operand::Void) => mir::Terminator::Ret(None),
            ir::Terminator::Ret(value) => {
                let value = self.lower_ir_operand(value);
                if let Some(addr) = self.agg_return_addr {
                    self.copy_aggregate(
                        Operand::Location(addr),
                        value,
                        &self.function.signature.result,
                        out,
                    );
                    mir::Terminator::Ret(None)
                } else {
                    mir::Terminator::Ret(Some(value))
                }
            }
        }
    }

    /// 在前驱边上插入 phi 复制，必要时追加边块。
    fn lower_phis(
        &mut self,
        body: &ir::FunctionBody,
        blocks: &mut Vec<mir::BasicBlock<mir::VReg>>,
    ) {
        for (index, block) in body.blocks.iter().enumerate() {
            let target = ir::BlockId(index as u32);
            for (pred, copies) in self.collect_phi_copies(block, &body.instructions) {
                Self::lower_phi_edge(pred, target, copies, blocks);
            }
        }
    }

    fn collect_phi_copies(
        &self,
        block: &ir::BasicBlock,
        instructions: &[ir::Instruction],
    ) -> BTreeMap<usize, Vec<PhiCopy>> {
        let mut copies_by_pred = BTreeMap::<_, Vec<_>>::new();
        let incomings = block.phi_incomings(instructions);
        for (&id, incoming) in block.instructions.iter().zip(incomings) {
            let Some(Operand::Location(dst)) = self.values[usize::from(id)] else {
                unreachable!("phi 结果必须位于虚拟寄存器中");
            };
            for &(pred, value) in incoming {
                let src = self.lower_ir_operand(value);
                if src == Operand::Location(dst) {
                    continue;
                }
                let copies = copies_by_pred.entry(usize::from(pred)).or_default();
                // 同一前驱的重复边传入相同的值，每条 phi 只复制一次。
                if copies.last().is_none_or(|&(last_dst, _)| last_dst != dst) {
                    copies.push((dst, src));
                }
            }
        }
        copies_by_pred
    }

    fn lower_phi_edge(
        pred: usize,
        target: ir::BlockId,
        copies: Vec<PhiCopy>,
        blocks: &mut Vec<mir::BasicBlock<mir::VReg>>,
    ) {
        let copy = mir::Instruction::ParallelCopy(copies);
        let block_count = blocks.len();
        let block = &mut blocks[pred];
        match &mut block.terminator {
            mir::Terminator::Br(successor) => {
                debug_assert_eq!(*successor, target);
                block.instructions.push(copy);
            }
            mir::Terminator::CondBr {
                then_block,
                else_block,
                ..
            } => {
                let edge = ir::BlockId(u32::try_from(block_count).expect("基本块编号耗尽"));
                for successor in [then_block, else_block] {
                    if *successor == target {
                        *successor = edge;
                    }
                }
                blocks.push(mir::BasicBlock {
                    instructions: vec![copy],
                    terminator: mir::Terminator::Br(target),
                });
            }
            mir::Terminator::Ret(_) => unreachable!("返回块不能是 phi 的前驱"),
        }
    }

    fn lower_load(&mut self, dst: Operand, ty: &ir::IrTy, ptr: ir::Operand, out: &mut Insts) {
        let ptr = self.lower_ir_operand(ptr);
        let kind = match ty {
            ir::IrTy::I1 => mir::LoadKind::ByteUnsigned,
            ir::IrTy::I32 | ir::IrTy::Ptr => mir::LoadKind::Word,
            ir::IrTy::Array { .. } | ir::IrTy::Struct(_) => {
                self.copy_aggregate(dst, ptr, ty, out);
                return;
            }
            ir::IrTy::Void => unreachable!("Load 必须有可加载的类型"),
        };
        let Operand::Location(dst) = dst else {
            unreachable!("标量 Load 的结果必须位于虚拟寄存器中");
        };
        let addr = self.lower_address(ptr, 0, out);
        out.push(mir::Instruction::Load { kind, dst, addr });
    }

    fn lower_store(
        &mut self,
        ty: &ir::IrTy,
        value: ir::Operand,
        ptr: ir::Operand,
        out: &mut Insts,
    ) {
        let ptr = self.lower_ir_operand(ptr);
        let value = self.lower_ir_operand(value);
        let kind = match ty {
            ir::IrTy::I1 => mir::StoreKind::Byte,
            ir::IrTy::I32 | ir::IrTy::Ptr => mir::StoreKind::Word,
            ir::IrTy::Array { .. } | ir::IrTy::Struct(_) => {
                self.copy_aggregate(ptr, value, ty, out);
                return;
            }
            ir::IrTy::Void => unreachable!("Store 必须有可存储的类型"),
        };
        let addr = self.lower_address(ptr, 0, out);
        let value = self.materialize(value, out);
        out.push(mir::Instruction::Store { kind, addr, value });
    }

    fn lower_gep(
        &mut self,
        dst: mir::VReg,
        source_ty: &ir::IrTy,
        ptr: ir::Operand,
        indices: &[ir::Operand],
        out: &mut Insts,
    ) {
        let base = self.lower_ir_operand(ptr);
        let mut ty = source_ty;
        let mut offset = 0i32;
        let mut dynamic_offset = None;

        for (position, &index) in indices.iter().enumerate() {
            // 首个索引跨过整个源类型，后续索引才进入聚合类型。
            if position != 0 {
                match ty {
                    ir::IrTy::Array { element, .. } => ty = element,
                    ir::IrTy::Struct(id) => {
                        let ir::Operand::Constant(ir::Constant::I32(field)) = index else {
                            unreachable!("结构体字段索引必须是常量");
                        };
                        offset = offset.wrapping_add(self.module.field_offset(*id, field) as i32);
                        let fields = self.module.structs[u32::from(*id) as usize]
                            .fields
                            .as_ref()
                            .expect("结构体必须已定义");
                        ty = &fields[field as usize];
                        continue;
                    }
                    _ => unreachable!("GEP 的后续索引必须作用于聚合类型"),
                }
            }

            let stride = self.module.size_of(ty);
            let index = self.lower_ir_operand(index);
            if let Operand::Imm(index) = index {
                offset = offset.wrapping_add(index.wrapping_mul(stride as i32));
                continue;
            }

            let index = self.materialize(index, out);
            let stride = self.materialize(Operand::Imm(stride as i32), out);
            let scaled = self.alloc_vreg();
            out.push(mir::Instruction::Binary {
                op: mir::BinaryOp::Mul,
                dst: scaled,
                lhs: index,
                rhs: stride,
            });
            dynamic_offset = Some(if let Some(lhs) = dynamic_offset {
                let dst = self.alloc_vreg();
                out.push(mir::Instruction::Binary {
                    op: mir::BinaryOp::Add,
                    dst,
                    lhs,
                    rhs: scaled,
                });
                dst
            } else {
                scaled
            });
        }
        
        // 把 lower_address 的结果写进虚拟寄存器
        let base = match self.lower_address(base, offset, out) {
            Address::Stack(addr) => Operand::StackAddr(addr),
            Address::BaseOffset { base, offset: 0 } => Operand::Location(base),
            Address::BaseOffset { base, offset } => {
                let addr = if dynamic_offset.is_some() {
                    self.alloc_vreg()
                } else {
                    dst
                };
                out.push(mir::Instruction::BinaryImm {
                    op: mir::BinaryImmOp::Addi,
                    dst: addr,
                    lhs: base,
                    imm: offset,
                });
                Operand::Location(addr)
            }
        };
        if let Some(rhs) = dynamic_offset {
            let lhs = self.materialize(base, out);
            out.push(mir::Instruction::Binary {
                op: mir::BinaryOp::Add,
                dst,
                lhs,
                rhs,
            });
        } else if base != Operand::Location(dst) {
            out.push(mir::Instruction::Copy { dst, src: base });
        }
    }

    fn lower_binary(
        &mut self,
        dst: mir::VReg,
        op: ir::BinaryOp,
        lhs: ir::Operand,
        rhs: ir::Operand,
        out: &mut Insts,
    ) {
        use mir::{BinaryImmOp, BinaryOp};

        let op = match op {
            ir::BinaryOp::Add => BinaryOp::Add,
            ir::BinaryOp::Sub => BinaryOp::Sub,
            ir::BinaryOp::Mul => BinaryOp::Mul,
            ir::BinaryOp::SDiv => BinaryOp::Div,
            ir::BinaryOp::UDiv => BinaryOp::Divu,
            ir::BinaryOp::SRem => BinaryOp::Rem,
            ir::BinaryOp::URem => BinaryOp::Remu,
            ir::BinaryOp::And => BinaryOp::And,
            ir::BinaryOp::Or => BinaryOp::Or,
            ir::BinaryOp::Xor => BinaryOp::Xor,
            ir::BinaryOp::Shl => BinaryOp::Sll,
            ir::BinaryOp::AShr => BinaryOp::Sra,
            ir::BinaryOp::LShr => BinaryOp::Srl,
        };
        let mut lhs = self.lower_ir_operand(lhs);
        let mut rhs = self.lower_ir_operand(rhs);
        if matches!(
            op,
            BinaryOp::Add | BinaryOp::And | BinaryOp::Or | BinaryOp::Xor
        ) && matches!(lhs, Operand::Imm(_))
        {
            std::mem::swap(&mut lhs, &mut rhs);
        }

        if let Operand::Imm(imm) = rhs {
            let immediate = match op {
                BinaryOp::Add => Some((BinaryImmOp::Addi, imm)),
                BinaryOp::Sub => Some((BinaryImmOp::Addi, imm.wrapping_neg())),
                BinaryOp::And => Some((BinaryImmOp::Andi, imm)),
                BinaryOp::Or => Some((BinaryImmOp::Ori, imm)),
                BinaryOp::Xor => Some((BinaryImmOp::Xori, imm)),
                BinaryOp::Sll => Some((BinaryImmOp::Slli, imm & 31)),
                BinaryOp::Sra => Some((BinaryImmOp::Srai, imm & 31)),
                BinaryOp::Srl => Some((BinaryImmOp::Srli, imm & 31)),
                _ => None,
            };
            if let Some((op, imm)) = immediate.filter(|&(_, imm)| (-2048..=2047).contains(&imm)) {
                let lhs = self.materialize(lhs, out);
                out.push(mir::Instruction::BinaryImm { op, dst, lhs, imm });
                return;
            }
        }

        let lhs = self.materialize(lhs, out);
        let rhs = self.materialize(rhs, out);
        out.push(mir::Instruction::Binary { op, dst, lhs, rhs });
    }

    fn lower_icmp(
        &mut self,
        dst: mir::VReg,
        predicate: ir::IntPredicate,
        lhs: ir::Operand,
        rhs: ir::Operand,
        out: &mut Insts,
    ) {
        use ir::IntPredicate::*;
        use mir::{BinaryImmOp, BinaryOp, Instruction, UnaryOp};

        if matches!(predicate, Eq | Ne) {
            let src = self.alloc_vreg();
            self.lower_binary(src, ir::BinaryOp::Xor, lhs, rhs, out);
            let op = if predicate == Eq {
                UnaryOp::Seqz
            } else {
                UnaryOp::Snez
            };
            out.push(Instruction::Unary { op, dst, src });
            return;
        }

        // 将有序比较转成小于比较，必要时交换操作数或对结果取反。
        let signed = matches!(predicate, Slt | Sle | Sgt | Sge);
        // 有符号 i1 的 true 表示 -1，和寄存器中 0、1 的顺序相反。
        let signed_i1 = signed && *lhs.ty(self.function) == ir::IrTy::I1;
        let swap = matches!(predicate, Sle | Sgt | Ule | Ugt) ^ signed_i1;
        let invert = matches!(predicate, Sle | Sge | Ule | Uge);
        let (lhs, rhs) = if swap { (rhs, lhs) } else { (lhs, rhs) };
        let lhs = self.lower_ir_operand(lhs);
        let rhs = self.lower_ir_operand(rhs);
        let lhs = self.materialize(lhs, out);
        let cmp_dst = if invert { self.alloc_vreg() } else { dst };
        let (reg_op, imm_op) = if signed {
            (BinaryOp::Slt, BinaryImmOp::Slti)
        } else {
            (BinaryOp::Sltu, BinaryImmOp::Sltiu)
        };

        match rhs {
            Operand::Imm(imm) if (-2048..=2047).contains(&imm) => {
                out.push(Instruction::BinaryImm {
                    op: imm_op,
                    dst: cmp_dst,
                    lhs,
                    imm,
                });
            }
            rhs => {
                let rhs = self.materialize(rhs, out);
                out.push(Instruction::Binary {
                    op: reg_op,
                    dst: cmp_dst,
                    lhs,
                    rhs,
                });
            }
        }
        if invert {
            out.push(Instruction::Unary {
                op: UnaryOp::Seqz,
                dst,
                src: cmp_dst,
            });
        }
    }

    fn lower_call(
        &mut self,
        dst: Option<Operand>,
        callee: ir::FunctionId,
        args: &[ir::Operand],
        out: &mut Insts,
    ) {
        let callee = &self.module.functions[u32::from(callee) as usize];
        let mut lowered_args =
            Vec::with_capacity(args.len() + usize::from(callee.signature.result.is_aggregate()));
        let dst = match dst {
            Some(addr @ Operand::StackAddr(_)) => {
                lowered_args.push(addr);
                None
            }
            Some(Operand::Location(reg)) => Some(reg),
            None => None,
            Some(Operand::Imm(_)) => unreachable!("调用结果不能是立即数"),
        };

        // 聚合实参已表示为地址，由被调用方在绑定参数时复制。
        lowered_args.extend(args.iter().map(|&arg| self.lower_ir_operand(arg)));
        out.push(mir::Instruction::Call {
            callee: callee.name.clone(),
            args: lowered_args,
            dst,
        });
    }

    fn lower_ir_operand(&self, value: ir::Operand) -> Operand {
        match value {
            ir::Operand::Void => unreachable!("值操作数不能是 Void"),
            ir::Operand::Parameter(index) => Operand::Location(self.params[index as usize]),
            ir::Operand::Instruction(id) => {
                self.values[usize::from(id)].expect("指令操作数必须有结果位置")
            }
            ir::Operand::Constant(ir::Constant::I1(value)) => Operand::Imm(i32::from(value)),
            ir::Operand::Constant(ir::Constant::I32(value)) => Operand::Imm(value as i32),
        }
    }

    fn materialize(&mut self, value: Operand, out: &mut Insts) -> mir::VReg {
        if let Operand::Location(reg) = value {
            return reg;
        }
        let dst = self.alloc_vreg();
        out.push(mir::Instruction::Copy { dst, src: value });
        dst
    }

    fn lower_address(&mut self, base: Operand, offset: i32, out: &mut Insts) -> Address {
        if let Operand::StackAddr(addr) = base {
            return Address::Stack(mir::StackAddr {
                offset: addr.offset.wrapping_add(offset),
                ..addr
            });
        }

        let base = self.materialize(base, out);
        if (-2048..=2047).contains(&offset) {
            return Address::BaseOffset { base, offset };
        }

        let offset = self.materialize(Operand::Imm(offset), out);
        let dst = self.alloc_vreg();
        out.push(mir::Instruction::Binary {
            op: mir::BinaryOp::Add,
            dst,
            lhs: base,
            rhs: offset,
        });
        Address::BaseOffset {
            base: dst,
            offset: 0,
        }
    }

    fn copy_aggregate(&mut self, dst: Operand, src: Operand, ty: &ir::IrTy, out: &mut Insts) {
        out.push(mir::Instruction::Call {
            callee: "memmove".into(),
            args: vec![dst, src, Operand::Imm(self.module.size_of(ty) as i32)],
            dst: None,
        });
    }

    fn alloc_vreg(&mut self) -> mir::VReg {
        let reg = mir::VReg(self.next_vreg);
        self.next_vreg = self.next_vreg.checked_add(1).expect("虚拟寄存器编号耗尽");
        reg
    }

    fn alloc_stack_slot(&mut self, ty: &ir::IrTy) -> mir::StackAddr {
        let slots = &mut self.stack_frame.slots;
        let slot = mir::StackSlotId(u32::try_from(slots.len()).expect("栈槽编号耗尽"));
        slots.push(mir::StackSlot {
            size: self.module.size_of(ty),
            align: self.module.align_of(ty),
        });
        mir::StackAddr { slot, offset: 0 }
    }
}

use crate::{
    frontend::ast::Expr,
    ir::{BinaryOp, Constant, IntPredicate, IrTy, Operand, Terminator},
    semantic::Ty,
};

use super::{IrLowerer, expr::LoweredExpr, runtime::RuntimeFunction};

impl IrLowerer<'_> {
    fn vec_fields(&mut self, vec_ptr: Operand) -> [Operand; 3] {
        let ty = IrTy::Struct(self.vec_struct.expect("Vec must be declared"));
        [0, 1, 2].map(|index| {
            self.builder.get_element_ptr(
                ty.clone(),
                vec_ptr,
                vec![Operand::const_i32(0), Operand::const_i32(index)],
            )
        })
    }

    pub(super) fn lower_vec_new(&mut self, inner_ty: &Ty) -> Result<LoweredExpr, ()> {
        let ty = Ty::Vec(Box::new(inner_ty.clone()));
        let vec_ptr = self.builder.alloca_in_entry(self.lower_ty(ty.clone()));
        let [data_ptr, len_ptr, capacity_ptr] = self.vec_fields(vec_ptr);
        self.builder
            .store(Operand::Constant(Constant::Null), data_ptr);
        self.builder.store(Operand::const_i32(0), len_ptr);
        self.builder.store(Operand::const_i32(0), capacity_ptr);
        Ok(LoweredExpr::place(ty, vec_ptr))
    }

    pub(super) fn lower_vec_len(&mut self, receiver: &Expr) -> Result<LoweredExpr, ()> {
        let vec = self.lower_expr(receiver)?.deref_all(self);
        let len = vec.field(1, Ty::USize, self).as_value(self);
        Ok(LoweredExpr::value(Ty::USize, len))
    }

    pub(super) fn lower_vec_is_empty(&mut self, receiver: &Expr) -> Result<LoweredExpr, ()> {
        let len = self.lower_vec_len(receiver)?.as_value(self);
        let is_empty = self
            .builder
            .icmp(IntPredicate::Eq, len, Operand::const_i32(0));
        Ok(LoweredExpr::value(Ty::Bool, is_empty))
    }

    pub(super) fn lower_vec_push(
        &mut self,
        inner_ty: &Ty,
        receiver: &Expr,
        value: &Expr,
    ) -> Result<LoweredExpr, ()> {
        let vec_ptr = self.lower_expr(receiver)?.deref_all(self).as_place(self);
        let value = self.lower_expr(value)?.as_value(self);
        let [data_ptr, len_ptr, capacity_ptr] = self.vec_fields(vec_ptr);
        let len = self.builder.load(IrTy::I32, len_ptr);
        let capacity = self.builder.load(IrTy::I32, capacity_ptr);
        let full = self.builder.icmp(IntPredicate::Eq, len, capacity);
        let grow = self.builder.create_block();
        let append = self.builder.create_block();
        self.builder.terminate(Terminator::CondBr {
            condition: full,
            then_block: grow,
            else_block: append,
        });

        self.builder.position_at_end(grow);
        let ir_ty = self.lower_ty(inner_ty.clone());
        let size = self.builder.module.size_of(&ir_ty);
        self.builder.call(
            self.runtime_functions[&RuntimeFunction::VecGrow],
            vec![vec_ptr, Operand::const_i32(size)],
        );
        self.builder.terminate(Terminator::Br(append));

        self.builder.position_at_end(append);
        let data = self.builder.load(IrTy::Ptr, data_ptr);
        let slot = self.builder.get_element_ptr(ir_ty, data, vec![len]);
        self.builder.store(value, slot);
        let next_len = self
            .builder
            .binary(BinaryOp::Add, len, Operand::const_i32(1));
        self.builder.store(next_len, len_ptr);
        Ok(LoweredExpr::value(Ty::Unit, Operand::Void))
    }

    pub(super) fn lower_vec_remove(
        &mut self,
        inner_ty: &Ty,
        receiver: &Expr,
        index: &Expr,
    ) -> Result<LoweredExpr, ()> {
        let vec_ptr = self.lower_expr(receiver)?.deref_all(self).as_place(self);
        let index = self.lower_expr(index)?.as_value(self);
        let ir_ty = self.lower_ty(inner_ty.clone());
        let size = self.builder.module.size_of(&ir_ty);
        let result = self.builder.alloca_in_entry(ir_ty);
        self.builder.call(
            self.runtime_functions[&RuntimeFunction::VecRemove],
            vec![vec_ptr, index, result, Operand::const_i32(size)],
        );
        Ok(LoweredExpr::place(inner_ty.clone(), result))
    }
}

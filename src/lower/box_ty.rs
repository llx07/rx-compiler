use crate::{frontend::ast::Expr, ir::Operand, semantic::Ty};

use super::{IrLowerer, expr::LoweredExpr, runtime::RuntimeFunction};

impl IrLowerer<'_> {
    pub(super) fn lower_box_new(&mut self, inner_ty: &Ty, value: &Expr) -> Result<LoweredExpr, ()> {
        let value = self.lower_expr(value)?.as_value(self);
        let ir_ty = self.lower_ty(inner_ty.clone());
        let ptr = self.builder.call(
            self.runtime_functions[&RuntimeFunction::Alloc],
            vec![
                Operand::const_i32(self.builder.module.size_of(&ir_ty)),
                Operand::const_i32(self.builder.module.align_of(&ir_ty)),
            ],
        );
        self.builder.store(value, ptr);

        Ok(LoweredExpr::value(Ty::Box(Box::new(inner_ty.clone())), ptr))
    }
}

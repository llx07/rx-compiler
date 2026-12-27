use crate::{
    frontend::ast,
    ir::{FunctionId, IntPredicate, IrTy, Operand, Signature, Terminator},
    semantic::{Ty, TypeDef},
};

use super::{IrLowerer, expr::LoweredExpr};

impl IrLowerer<'_> {
    fn get_or_declare_equality(&mut self, ty: &Ty) -> FunctionId {
        if let Some(id) = self.equality_fns.get(ty) {
            return *id;
        }
        let name = format!("__rx_builtin_{}_eq", self.mangle_ty(ty));
        let id = self.builder.declare_function(
            name,
            Signature {
                params: vec![IrTy::Ptr, IrTy::Ptr],
                result: IrTy::I1,
            },
        );
        self.equality_fns.insert(ty.clone(), id);
        self.pending_equality.push((ty.clone(), id));
        id
    }

    pub(super) fn lower_equality_expr(
        &mut self,
        binary: &ast::BinaryExpr,
    ) -> Result<LoweredExpr, ()> {
        let lhs = self.lower_expr(&binary.lhs)?;
        let lhs = lhs.deref_all(self);
        let rhs = self.lower_expr(&binary.rhs)?;
        let rhs = rhs.deref_all(self);
        Ok(self.lower_equality(binary.op, lhs, rhs))
    }

    fn lower_equality(
        &mut self,
        op: ast::BinaryOp,
        lhs: LoweredExpr,
        rhs: LoweredExpr,
    ) -> LoweredExpr {
        let lhs = lhs.deref_all(self);
        let rhs = rhs.deref_all(self);
        let value = match lhs.ty() {
            Ty::I32 | Ty::U32 | Ty::ISize | Ty::USize | Ty::Bool => {
                let predicate = if op == ast::BinaryOp::Eq {
                    IntPredicate::Eq
                } else {
                    IntPredicate::Ne
                };
                let lhs = lhs.as_value(self);
                let rhs = rhs.as_value(self);
                self.builder.icmp(predicate, lhs, rhs)
            }
            Ty::Struct(_) | Ty::Array { .. } | Ty::Vec(_) => {
                let function = self.get_or_declare_equality(lhs.ty());
                let lhs = lhs.as_place(self);
                let rhs = rhs.as_place(self);
                let equal = self.builder.call(function, vec![lhs, rhs]);
                if op == ast::BinaryOp::Ne {
                    self.builder.not(equal)
                } else {
                    equal
                }
            }
            _ => unreachable!("unsupported equality operand"),
        };
        LoweredExpr::value(Ty::Bool, value)
    }

    pub(super) fn define_equalities(&mut self) {
        while let Some((ty, function_id)) = self.pending_equality.pop() {
            self.define_equality(&ty, &function_id);
        }
    }

    fn define_equality(&mut self, ty: &Ty, function_id: &FunctionId) {
        self.builder.define_function(*function_id);
        let mut cur = self.builder.create_block();
        let success = self.builder.create_block();
        let failed = self.builder.create_block();

        self.builder.position_at_end(success);
        self.builder
            .terminate(Terminator::Ret(Operand::const_i1(true)));

        self.builder.position_at_end(failed);
        self.builder
            .terminate(Terminator::Ret(Operand::const_i1(false)));

        self.builder.position_at_end(cur);

        match ty {
            Ty::Array { elem, .. } | Ty::Vec(elem) => {
                let (lhs_data, rhs_data, len) = match ty {
                    Ty::Array { len, .. } => (
                        Operand::Parameter(0),
                        Operand::Parameter(1),
                        Operand::const_i32(*len as u32),
                    ),
                    Ty::Vec(_) => {
                        let [(lhs, len), (rhs, rhs_len)] =
                            [Operand::Parameter(0), Operand::Parameter(1)].map(|ptr| {
                                let value = LoweredExpr::place(ty.clone(), ptr);
                                let data_ty = Ty::Ref {
                                    is_mut: false,
                                    inner: elem.clone(),
                                };
                                let data = value.field(0, data_ty, self).as_value(self);
                                let len = value.field(1, Ty::USize, self).as_value(self);
                                (data, len)
                            });
                        // comparing their length before
                        let equal = self.builder.icmp(IntPredicate::Eq, len, rhs_len);
                        let next = self.builder.create_block();
                        self.builder.terminate(Terminator::CondBr {
                            condition: equal,
                            then_block: next,
                            else_block: failed,
                        });
                        self.builder.position_at_end(next);
                        (lhs, rhs, len)
                    }
                    _ => unreachable!(),
                };

                let index_ptr = self.builder.alloca_in_entry(IrTy::I32);
                self.builder.store(Operand::const_i32(0), index_ptr);

                let condition = self.builder.create_block();
                let body = self.builder.create_block();

                self.builder.terminate(Terminator::Br(condition));

                self.builder.position_at_end(condition);
                let index = self.builder.load(IrTy::I32, index_ptr);
                let in_bounds = self.builder.icmp(IntPredicate::Ult, index, len);
                self.builder.terminate(Terminator::CondBr {
                    condition: in_bounds,
                    then_block: body,
                    else_block: success,
                });

                self.builder.position_at_end(body);
                let (source_ty, indices) = match ty {
                    Ty::Array { .. } => (
                        self.lower_ty(ty.clone()),
                        vec![Operand::const_i32(0), index],
                    ),
                    Ty::Vec(_) => (self.lower_ty(elem.as_ref().clone()), vec![index]),
                    _ => unreachable!(),
                };
                let [lhs, rhs] = [lhs_data, rhs_data].map(|data| {
                    self.builder
                        .get_element_ptr(source_ty.clone(), data, indices.clone())
                });
                let lhs = LoweredExpr::place(elem.as_ref().clone(), lhs);
                let rhs = LoweredExpr::place(elem.as_ref().clone(), rhs);
                let equal = self
                    .lower_equality(ast::BinaryOp::Eq, lhs, rhs)
                    .as_value(self);
                let index =
                    self.builder
                        .binary(crate::ir::BinaryOp::Add, index, Operand::const_i32(1));
                self.builder.store(index, index_ptr);
                self.builder.terminate(Terminator::CondBr {
                    condition: equal,
                    then_block: condition,
                    else_block: failed,
                });
            }
            Ty::Struct(type_id) => {
                let TypeDef::Struct(structure) = self.semantic.get_type_def(*type_id) else {
                    unreachable!("struct type must refer to a struct definition")
                };
                let fields = structure
                    .fields
                    .iter()
                    .map(|(_, field)| field.ty.as_ref().unwrap().clone())
                    .collect::<Vec<_>>();
                let lhs = LoweredExpr::place(ty.clone(), Operand::Parameter(0));
                let rhs = LoweredExpr::place(ty.clone(), Operand::Parameter(1));
                for (index, field_ty) in fields.into_iter().enumerate() {
                    let lhs = lhs.field(index as u32, field_ty.clone(), self);
                    let rhs = rhs.field(index as u32, field_ty, self);
                    let equal = self
                        .lower_equality(ast::BinaryOp::Eq, lhs, rhs)
                        .as_value(self);
                    let next = self.builder.create_block();
                    self.builder.terminate(Terminator::CondBr {
                        condition: equal,
                        then_block: next,
                        else_block: failed,
                    });
                    cur = next;
                    self.builder.position_at_end(cur);
                }
                self.builder.terminate(Terminator::Br(success));
            }
            _ => unreachable!("helper is only needed for aggregate types"),
        }
    }
}

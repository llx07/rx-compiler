use crate::{
    ir::IrTy,
    semantic::{BuiltinType, Ty, TypeDef, TypeId},
};

use super::IrLowerer;

impl IrLowerer<'_> {
    pub(super) fn mangle_ty(&self, ty: &Ty) -> String {
        let (name, inner) = match ty {
            Ty::I32 => ("i32".into(), None),
            Ty::U32 => ("u32".into(), None),
            Ty::ISize => ("isize".into(), None),
            Ty::USize => ("usize".into(), None),
            Ty::Bool => ("bool".into(), None),
            Ty::Unit => ("unit".into(), None),
            Ty::Never => ("never".into(), None),
            Ty::Struct(id) => {
                let TypeDef::Struct(structure) = self.semantic.get_type_def(*id) else {
                    unreachable!("struct type must refer to a struct definition")
                };
                (structure.name.clone(), None)
            }
            Ty::Vec(inner) => ("Vec".into(), Some(inner.as_ref())),
            Ty::Box(inner) => ("Box".into(), Some(inner.as_ref())),
            Ty::Ref { is_mut, inner } => (
                if *is_mut { "refmut" } else { "ref" }.into(),
                Some(inner.as_ref()),
            ),
            Ty::Array { elem, len } => (format!("array{len}"), Some(elem.as_ref())),
        };
        let mut encoded = format!("ty_{}{name}", name.len());
        if let Some(inner) = inner {
            encoded.push_str(&self.mangle_ty(inner));
        }
        encoded
    }

    /// Returns the storage size in bytes for RV32, including aggregate padding.
    pub(super) fn size_of(&self, ty: &IrTy) -> u32 {
        match ty {
            IrTy::Void => 0,
            IrTy::I1 | IrTy::I8 => 1,
            IrTy::I32 | IrTy::Ptr => 4,
            IrTy::Array { element, len } => self.size_of(element) * len,
            IrTy::Struct(id) => {
                let fields = self.builder.module.structs[u32::from(*id) as usize]
                    .fields
                    .as_ref()
                    .expect("struct must be defined before computing its layout");
                let mut size = 0u32;
                let mut align = 1;
                for field in fields {
                    let field_align = self.align_of(field);
                    size = size.next_multiple_of(field_align) + self.size_of(field);
                    align = align.max(field_align);
                }
                size.next_multiple_of(align)
            }
        }
    }

    /// Returns the natural storage alignment in bytes for RV32.
    pub(super) fn align_of(&self, ty: &IrTy) -> u32 {
        match ty {
            IrTy::Void | IrTy::I1 | IrTy::I8 => 1,
            IrTy::I32 | IrTy::Ptr => 4,
            IrTy::Array { element, .. } => self.align_of(element),
            IrTy::Struct(id) => self.builder.module.structs[u32::from(*id) as usize]
                .fields
                .as_ref()
                .expect("struct must be defined before computing its layout")
                .iter()
                .map(|field| self.align_of(field))
                .max()
                .unwrap_or(1),
        }
    }

    pub(super) fn lower_ty(&self, ty: Ty) -> IrTy {
        match ty {
            Ty::Vec(_) => IrTy::Struct(self.vec_struct.expect("Vec must be declared")),
            Ty::I32 | Ty::U32 | Ty::ISize | Ty::USize => IrTy::I32,
            Ty::Bool => IrTy::I1,
            Ty::Unit | Ty::Never => IrTy::Void,
            Ty::Struct(type_id) => {
                IrTy::Struct(*self.structs.get(&type_id).expect("all struct defined"))
            }
            Ty::Ref { .. } | Ty::Box(_) => IrTy::Ptr,
            Ty::Array { elem, len } => IrTy::Array {
                element: Box::new(self.lower_ty(*elem)),
                len: len as u32,
            },
        }
    }
    pub(super) fn declare_types(&mut self) -> Vec<TypeId> {
        let mut type_ids = Vec::new();
        for (type_id, def) in self.semantic.iter_types() {
            if let TypeDef::Struct(structure) = def {
                let id = self.builder.declare_struct(structure.name.clone());
                self.structs.insert(type_id, id);
                type_ids.push(type_id);
            } else if let TypeDef::Builtin(builtin) = def {
                if builtin.kind == BuiltinType::Vec {
                    let id = self.builder.declare_struct("__rx_vec".into());
                    self.builder
                        .define_struct(id, vec![IrTy::Ptr, IrTy::I32, IrTy::I32]);
                    self.vec_struct = Some(id);
                }
            }
        }
        type_ids
    }

    pub(super) fn lower_struct(&mut self, type_id: TypeId) {
        let type_def = self.semantic.get_type_def(type_id);
        let TypeDef::Struct(struct_def) = type_def else {
            unreachable!("type_id must be a struct")
        };

        let fields = struct_def
            .fields
            .iter()
            .map(|(_, field_def)| {
                self.lower_ty(
                    field_def
                        .ty
                        .as_ref()
                        .expect("ty of field should be collected")
                        .clone(),
                )
            })
            .collect::<Vec<_>>();

        let struct_id = self
            .structs
            .get(&type_id)
            .expect("struct should be defined");

        self.builder.define_struct(*struct_id, fields);
    }
}

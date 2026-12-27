use std::collections::HashMap;
use std::collections::hash_map::Entry;

use super::{apply_replacements, dom::DomInfo, replace_operand};
use crate::ir::{
    BinaryOp, BlockId, FunctionBody, InstId, InstructionKind, IntPredicate, IrTy, Operand,
};

pub(super) fn run(body: &mut FunctionBody) -> bool {
    let dom = DomInfo::new(body);
    let mut gvn = Gvn {
        body,
        dom: &dom,
        replacements: vec![None; body.instructions.len()],
        expressions: HashMap::new(),
    };
    gvn.visit_block(BlockId(0));
    let replacements = gvn.replacements;
    apply_replacements(body, &replacements)
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum ExprKey {
    Binary(BinaryOp, Operand, Operand),
    ICmp(IntPredicate, Operand, Operand),
    GetElementPtr(IrTy, Operand, Vec<Operand>),
    ZExt(Operand, IrTy),
}

struct Gvn<'a> {
    body: &'a FunctionBody,
    dom: &'a DomInfo,
    replacements: Vec<Option<Operand>>,
    expressions: HashMap<ExprKey, InstId>,
}

impl ExprKey {
    fn is_constant_gep(&self) -> bool {
        match self {
            Self::GetElementPtr(_, _, indices) => {
                indices.iter().all(|i| matches!(i, Operand::Constant(_)))
            }
            _ => false,
        }
    }
}

impl Gvn<'_> {
    fn visit_block(&mut self, block: BlockId) {
        let mut inserted = Vec::new();
        let mut loads = HashMap::new();
        let mut local_geps = HashMap::new();

        for &id in &self.body.blocks[usize::from(block)].instructions {
            let kind = &self.body.instructions[usize::from(id)].kind;

            // 最终得到的指令结果
            let leader = match kind {
                InstructionKind::Load { ty, ptr } => {
                    let key = (ty, self.resolve(*ptr));
                    *loads.entry(key).or_insert(id)
                }
                InstructionKind::Store { .. } | InstructionKind::Call { .. } => {
                    loads.clear();
                    continue;
                }
                _ => {
                    let Some(key) = self.expr_key(kind) else {
                        continue;
                    };
                    // 常量偏移不跨块复用
                    if key.is_constant_gep() {
                        *local_geps.entry(key).or_insert(id)
                    } else {
                        match self.expressions.entry(key) {
                            Entry::Occupied(entry) => *entry.get(),
                            Entry::Vacant(entry) => {
                                inserted.push(entry.key().clone());
                                entry.insert(id);
                                continue;
                            }
                        }
                    }
                }
            };

            // 有等价表达式，进行替换
            if leader != id {
                self.replacements[usize::from(id)] = Some(Operand::Instruction(leader));
            }
        }

        // 在支配数上 dfs
        for &child in self.dom.dom_children(block) {
            self.visit_block(child);
        }

        for key in inserted {
            self.expressions.remove(&key);
        }
    }

    fn resolve(&self, mut value: Operand) -> Operand {
        replace_operand(&mut value, &self.replacements);
        value
    }

    fn expr_key(&self, kind: &InstructionKind) -> Option<ExprKey> {
        use BinaryOp::{Add, And, Mul, Or, Xor};
        use IntPredicate::*;

        Some(match kind {
            InstructionKind::Binary { op, lhs, rhs } => {
                let (lhs, rhs) = (self.resolve(*lhs), self.resolve(*rhs));
                if matches!(op, Add | Mul | And | Or | Xor) && lhs > rhs {
                    ExprKey::Binary(*op, rhs, lhs)
                } else {
                    ExprKey::Binary(*op, lhs, rhs)
                }
            }
            InstructionKind::ICmp {
                predicate,
                lhs,
                rhs,
            } => {
                let (lhs, rhs) = (self.resolve(*lhs), self.resolve(*rhs));
                match predicate {
                    Sgt => ExprKey::ICmp(Slt, rhs, lhs),
                    Sge => ExprKey::ICmp(Sle, rhs, lhs),
                    Ugt => ExprKey::ICmp(Ult, rhs, lhs),
                    Uge => ExprKey::ICmp(Ule, rhs, lhs),
                    Eq | Ne if lhs > rhs => ExprKey::ICmp(*predicate, rhs, lhs),
                    _ => ExprKey::ICmp(*predicate, lhs, rhs),
                }
            }
            InstructionKind::GetElementPtr {
                source_ty,
                ptr,
                indices,
            } => ExprKey::GetElementPtr(
                source_ty.clone(),
                self.resolve(*ptr),
                indices.iter().map(|&index| self.resolve(index)).collect(),
            ),
            InstructionKind::ZExt { value, to } => ExprKey::ZExt(self.resolve(*value), to.clone()),
            _ => return None,
        })
    }
}

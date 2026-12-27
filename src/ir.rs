pub mod builder;
pub mod opt;
pub mod printer;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StructId(u32);

impl From<StructId> for u32 {
    fn from(id: StructId) -> Self {
        id.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FunctionId(u32);

impl From<FunctionId> for u32 {
    fn from(id: FunctionId) -> Self {
        id.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

impl From<BlockId> for usize {
    fn from(id: BlockId) -> Self {
        id.0 as usize
    }
}

impl From<BlockId> for u32 {
    fn from(id: BlockId) -> Self {
        id.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstId(u32);

impl From<InstId> for usize {
    fn from(id: InstId) -> Self {
        id.0 as usize
    }
}

impl From<InstId> for u32 {
    fn from(id: InstId) -> Self {
        id.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IrTy {
    Void,
    I1,
    I32,
    Ptr,
    Array { element: Box<IrTy>, len: u32 },
    Struct(StructId),
}

impl IrTy {
    pub fn is_aggregate(&self) -> bool {
        matches!(self, Self::Array { .. } | Self::Struct(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub params: Vec<IrTy>,
    pub result: IrTy,
}

#[derive(Debug)]
pub struct Module {
    pub structs: Vec<StructDef>,
    pub functions: Vec<Function>,
}

impl Module {
    /// Returns the field's byte offset from the start of the struct.
    pub fn field_offset(&self, id: StructId, field_index: u32) -> u32 {
        let fields = self.structs[u32::from(id) as usize]
            .fields
            .as_ref()
            .expect("struct must be defined before computing its layout");
        let field_index = field_index as usize;
        let mut offset = 0u32;
        for field in &fields[..field_index] {
            offset = offset.next_multiple_of(self.align_of(field)) + self.size_of(field);
        }
        offset.next_multiple_of(self.align_of(&fields[field_index]))
    }

    /// Returns the storage size in bytes for RV32, including aggregate padding.
    pub fn size_of(&self, ty: &IrTy) -> u32 {
        match ty {
            IrTy::Void => 0,
            IrTy::I1 => 1,
            IrTy::I32 | IrTy::Ptr => 4,
            IrTy::Array { element, len } => self.size_of(element) * len,
            IrTy::Struct(id) => {
                let fields = self.structs[u32::from(*id) as usize]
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
    pub fn align_of(&self, ty: &IrTy) -> u32 {
        match ty {
            IrTy::Void | IrTy::I1 => 1,
            IrTy::I32 | IrTy::Ptr => 4,
            IrTy::Array { element, .. } => self.align_of(element),
            IrTy::Struct(id) => self.structs[u32::from(*id) as usize]
                .fields
                .as_ref()
                .expect("struct must be defined before computing its layout")
                .iter()
                .map(|field| self.align_of(field))
                .max()
                .unwrap_or(1),
        }
    }
}

#[derive(Debug)]
pub struct StructDef {
    pub name: String,
    pub fields: Option<Vec<IrTy>>,
}

#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub signature: Signature,
    pub body: Option<FunctionBody>,
}

#[derive(Debug)]
pub struct FunctionBody {
    pub instructions: Vec<Instruction>,
    /// The first block is the function entry.
    pub blocks: Vec<BasicBlock>,
}

impl FunctionBody {
    pub fn append_instruction(&mut self, block: BlockId, inst: Instruction) -> InstId {
        let block = &mut self.blocks[usize::from(block)];
        assert!(
            block.terminator.is_none(),
            "cannot append an instruction to a terminated block"
        );
        let id = InstId(self.instructions.len() as u32);
        self.instructions.push(inst);
        block.instructions.push(id);
        id
    }

    /// 在入口块保留 alloca，将其余指令和终结指令移入新块，返回新块编号。
    pub fn split_entry(&mut self) -> BlockId {
        let header = BlockId(self.blocks.len() as u32);
        let entry = &mut self.blocks[0];
        let instructions = entry
            .instructions
            .extract_if(.., |id| {
                !matches!(
                    self.instructions[usize::from(*id)].kind,
                    InstructionKind::Alloca { .. }
                )
            })
            .collect();
        let terminator = entry.terminator.replace(Terminator::Br(header)).unwrap();

        for successor in terminator.successors() {
            self.blocks[usize::from(successor)].for_each_phi_incoming_mut(
                &mut self.instructions,
                |incoming| {
                    for (pred, _) in incoming {
                        if *pred == BlockId(0) {
                            *pred = header;
                        }
                    }
                },
            );
        }
        self.blocks.push(BasicBlock {
            instructions,
            terminator: Some(terminator),
        });
        header
    }

    /// 按块编号收集每条入边的前驱，保留重复边。尚无终结指令的块没有出边。
    pub fn predecessors(&self) -> Vec<Vec<BlockId>> {
        let mut preds = vec![Vec::new(); self.blocks.len()];
        for (index, block) in self.blocks.iter().enumerate() {
            if let Some(terminator) = &block.terminator {
                for successor in terminator.successors() {
                    preds[usize::from(successor)].push(BlockId(index as u32));
                }
            }
        }
        preds
    }

    pub fn insert_phi(
        &mut self,
        block: BlockId,
        ty: IrTy,
        incoming: Vec<(BlockId, Operand)>,
    ) -> InstId {
        let inst = Instruction {
            result_ty: Some(ty.clone()),
            kind: InstructionKind::Phi { ty, incoming },
        };
        let block = &mut self.blocks[usize::from(block)];
        let index = block.instructions.partition_point(|id| {
            matches!(
                self.instructions[usize::from(*id)].kind,
                InstructionKind::Phi { .. }
            )
        });
        let id = InstId(self.instructions.len() as u32);
        self.instructions.push(inst);
        block.instructions.insert(index, id);
        id
    }
}

#[derive(Debug, Clone)]
pub struct BasicBlock {
    pub instructions: Vec<InstId>,
    pub terminator: Option<Terminator>,
}

impl BasicBlock {
    /// 依次返回块首各条 phi 指令的传入项。
    pub fn phi_incomings<'a>(
        &self,
        instructions: &'a [Instruction],
    ) -> impl Iterator<Item = &'a [(BlockId, Operand)]> {
        self.instructions
            .iter()
            .map_while(move |&id| match &instructions[usize::from(id)].kind {
                InstructionKind::Phi { incoming, .. } => Some(incoming.as_slice()),
                _ => None,
            })
    }

    /// Visits the incoming list of each leading phi instruction in this block.
    pub fn for_each_phi_incoming_mut(
        &self,
        instructions: &mut [Instruction],
        mut f: impl FnMut(&mut Vec<(BlockId, Operand)>),
    ) {
        for &id in &self.instructions {
            let InstructionKind::Phi { incoming, .. } = &mut instructions[usize::from(id)].kind
            else {
                break;
            };
            f(incoming);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Constant {
    I1(bool),
    I32(u32),
    Null,
}

impl Constant {
    pub fn ty(&self) -> &'static IrTy {
        match self {
            Self::I1(_) => &IrTy::I1,
            Self::I32(_) => &IrTy::I32,
            Self::Null => &IrTy::Ptr,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Operand {
    Void,
    Parameter(u32),
    Instruction(InstId),
    Constant(Constant),
}

impl Operand {
    pub fn const_i1(value: bool) -> Self {
        Self::Constant(Constant::I1(value))
    }

    pub fn const_i32(value: u32) -> Self {
        Self::Constant(Constant::I32(value))
    }

    pub fn ty<'a>(&self, function: &'a Function) -> &'a IrTy {
        match self {
            Self::Void => &IrTy::Void,
            Self::Parameter(index) => &function.signature.params[*index as usize],
            Self::Instruction(id) => function
                .body
                .as_ref()
                .expect("instruction operand must belong to a function body")
                .instructions[id.0 as usize]
                .result_ty()
                .expect("instruction operand must have a result"),
            Self::Constant(constant) => constant.ty(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Instruction {
    pub kind: InstructionKind,
    result_ty: Option<IrTy>,
}

#[derive(Debug, Clone)]
pub enum InstructionKind {
    Phi {
        ty: IrTy,
        /// One value per incoming CFG edge. Edges from the same predecessor carry the same value.
        incoming: Vec<(BlockId, Operand)>,
    },
    Alloca {
        ty: IrTy,
    },
    Load {
        ty: IrTy,
        ptr: Operand,
    },
    Store {
        ty: IrTy,
        value: Operand,
        ptr: Operand,
    },
    GetElementPtr {
        source_ty: IrTy,
        ptr: Operand,
        indices: Vec<Operand>,
    },
    Binary {
        op: BinaryOp,
        lhs: Operand,
        rhs: Operand,
    },
    ICmp {
        predicate: IntPredicate,
        lhs: Operand,
        rhs: Operand,
    },
    ZExt {
        value: Operand,
        to: IrTy,
    },
    Call {
        function: FunctionId,
        args: Vec<Operand>,
    },
}

impl Instruction {
    pub fn result_ty(&self) -> Option<&IrTy> {
        self.result_ty.as_ref()
    }
}

impl InstructionKind {
    pub fn for_each_operand(&self, mut f: impl FnMut(Operand)) {
        match self {
            Self::Phi { incoming, .. } => {
                incoming.iter().for_each(|(_, value)| f(*value));
            }
            Self::Alloca { .. } => {}
            Self::Load { ptr, .. } => f(*ptr),
            Self::Store { value, ptr, .. } => {
                f(*value);
                f(*ptr);
            }
            Self::GetElementPtr { ptr, indices, .. } => {
                f(*ptr);
                indices.iter().for_each(|index| f(*index));
            }
            Self::Binary { lhs, rhs, .. } | Self::ICmp { lhs, rhs, .. } => {
                f(*lhs);
                f(*rhs);
            }
            Self::ZExt { value, .. } => f(*value),
            Self::Call { args, .. } => args.iter().for_each(|arg| f(*arg)),
        }
    }

    pub fn for_each_operand_mut(&mut self, mut f: impl FnMut(&mut Operand)) {
        match self {
            Self::Phi { incoming, .. } => {
                incoming.iter_mut().for_each(|(_, value)| f(value));
            }
            Self::Alloca { .. } => {}
            Self::Load { ptr, .. } => f(ptr),
            Self::Store { value, ptr, .. } => {
                f(value);
                f(ptr);
            }
            Self::GetElementPtr { ptr, indices, .. } => {
                f(ptr);
                indices.iter_mut().for_each(f);
            }
            Self::Binary { lhs, rhs, .. } | Self::ICmp { lhs, rhs, .. } => {
                f(lhs);
                f(rhs);
            }
            Self::ZExt { value, .. } => f(value),
            Self::Call { args, .. } => args.iter_mut().for_each(f),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    SDiv,
    UDiv,
    SRem,
    URem,
    And,
    Or,
    Xor,
    Shl,
    AShr,
    LShr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntPredicate {
    Eq,
    Ne,
    Slt,
    Sle,
    Sgt,
    Sge,
    Ult,
    Ule,
    Ugt,
    Uge,
}

#[derive(Debug, Clone)]
pub enum Terminator {
    Br(BlockId),
    CondBr {
        condition: Operand,
        then_block: BlockId,
        else_block: BlockId,
    },
    Ret(Operand),
}

impl Terminator {
    /// Yields one target per outgoing CFG edge (preserving duplicate edges).
    pub fn successors(&self) -> impl Iterator<Item = BlockId> + use<> {
        let (first, second) = match *self {
            Self::Br(target) => (Some(target), None),
            Self::CondBr {
                then_block,
                else_block,
                ..
            } => (Some(then_block), Some(else_block)),
            Self::Ret(_) => (None, None),
        };
        first.into_iter().chain(second)
    }

    pub fn for_each_successor_mut(&mut self, mut f: impl FnMut(&mut BlockId)) {
        match self {
            Self::Br(target) => f(target),
            Self::CondBr {
                then_block,
                else_block,
                ..
            } => {
                f(then_block);
                f(else_block);
            }
            Self::Ret(_) => {}
        }
    }

    pub fn for_each_operand(&self, mut f: impl FnMut(Operand)) {
        match *self {
            Self::Br(_) => {}
            Self::CondBr { condition, .. } => f(condition),
            Self::Ret(value) => {
                if value != Operand::Void {
                    f(value);
                }
            }
        }
    }

    pub fn for_each_operand_mut(&mut self, mut f: impl FnMut(&mut Operand)) {
        match self {
            Self::Br(_) => {}
            Self::CondBr { condition, .. } => f(condition),
            Self::Ret(value) => {
                if *value != Operand::Void {
                    f(value);
                }
            }
        }
    }
}

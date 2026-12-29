//! Lowering from the type-checked syntax tree to IR (docs/TASKS.md T4.3, T4.4, Phase 7).
//!
//! Relies on the type checker's results: expression types, implicit conversions, and name
//! resolutions. Only error-free modules are lowered.
//!
//! Struct `==` and `toString()` and enum `name()` become generated IR functions, created the
//! first time they are used, so every backend gets them for free.

use std::collections::HashMap;

use lynx_diagnostics::{Diagnostic, FileId, Span, codes};
use lynx_sema::{
    ArithmeticOp, BuiltinMethod, Checked, DefId, DefKind, FnId, FnKind, Intrinsic, Resolution,
    consts::Const as SemaConst,
    types::{Ty, TyKind, Types},
};
use lynx_syntax::ast::{
    self as ast, ExprId, ExprKind, Literal, PrimitiveType as P, StmtId, StmtKind,
};

use crate::ir::*;

#[derive(Clone, Copy, Debug)]
pub struct LowerOptions {
    /// Debug builds trap on integer overflow; release builds wrap (Specification §4.1).
    pub overflow_checks: bool,
}

/// Each type parameter with its type argument.
type TypeMap = Vec<(u32, Ty)>;

/// How deeply type arguments may nest before instantiation is taken to be unbounded.
const MAX_DEPTH: usize = 24;

/// Lowers a module that type-checked without errors.
pub fn lower(
    module: &ast::Module,
    checked: &Checked,
    options: LowerOptions,
) -> Result<Program, Vec<Diagnostic>> {
    let mut lowerer = Lowerer {
        ast: &module.ast,
        checked,
        types: checked.types.clone(),
        subst: Vec::new(),
        decls: HashMap::new(),
        module_tags: module
            .units
            .iter()
            .enumerate()
            .filter(|(_, u)| u.file != module.file)
            .map(|(i, u)| (u.file, format!("m{i}")))
            .collect(),
        shared_names: {
            let mut seen = std::collections::HashSet::new();
            let mut shared = std::collections::HashSet::new();
            let names = checked
                .defs
                .iter()
                .map(|d| d.name.clone())
                .chain(checked.enums.iter().map(|e| e.name.clone()));
            for name in names {
                if !seen.insert(name.clone()) {
                    shared.insert(name);
                }
            }
            shared
        },
        core: module.core,
        fn_instances: HashMap::new(),
        class_instances: HashMap::new(),
        built_classes: std::collections::HashSet::new(),
        struct_instances: HashMap::new(),
        pending_bodies: Vec::new(),
        options,
        diagnostics: Vec::new(),
        local_by_span: checked
            .locals
            .iter()
            .enumerate()
            .map(|(i, local)| (at(local.span), lynx_sema::LocalId(i as u32)))
            .collect(),
        fb: FnBuilder::default(),
        locals: HashMap::new(),
        loops: Vec::new(),
        program: Program::default(),
        def_ir: Vec::new(),
        struct_defs: Vec::new(),
        this: None,
        this_ty: None,
        constructor: false,
        generated: HashMap::new(),
        pending: Vec::new(),
        boxes: HashMap::new(),
        array_ids: HashMap::new(),
        option_ids: HashMap::new(),
        receivers: HashMap::new(),
        tries: Vec::new(),
        cells: HashMap::new(),
        cell_classes: HashMap::new(),
    };
    let program = lowerer.program(module);
    if lowerer.diagnostics.is_empty() {
        Ok(crate::opt::optimize(crate::prune::prune(program)))
    } else {
        Err(lowerer.diagnostics)
    }
}

/// Builds one function's blocks.
#[derive(Default)]
struct FnBuilder {
    locals: Vec<LocalDecl>,
    blocks: Vec<(Vec<Inst>, Option<Terminator>)>,
    /// The source statement of each instruction in `blocks`.
    spans: Vec<Vec<Option<Span>>>,
    current: usize,
    /// The statement being lowered.
    span: Option<Span>,
}

impl FnBuilder {
    fn local(&mut self, ty: Type, name: Option<String>) -> LocalId {
        self.locals.push(LocalDecl { ty, name });
        LocalId(self.locals.len() as u32 - 1)
    }

    fn block(&mut self) -> BlockId {
        self.blocks.push((Vec::new(), None));
        self.spans.push(Vec::new());
        BlockId(self.blocks.len() as u32 - 1)
    }

    fn switch_to(&mut self, block: BlockId) {
        self.current = block.0 as usize;
    }

    fn emit(&mut self, inst: Inst) {
        self.blocks[self.current].0.push(inst);
        self.spans[self.current].push(self.span);
    }

    /// Ends the current block. Code lowered afterwards lands in a fresh block that nothing
    /// jumps to, which is how statements after `return` or `break` are kept apart.
    fn terminate(&mut self, terminator: Terminator) {
        self.blocks[self.current].1 = Some(terminator);
        let dead = self.block();
        self.switch_to(dead);
    }

    fn is_terminated(&self) -> bool {
        self.blocks[self.current].1.is_some()
    }

    fn finish(self, fallthrough: Terminator) -> (Vec<LocalDecl>, Vec<Block>) {
        let last = self.current;
        let blocks = self
            .blocks
            .into_iter()
            .zip(self.spans)
            .enumerate()
            .map(|(i, ((insts, terminator), spans))| Block {
                insts,
                terminator: terminator.unwrap_or(if i == last {
                    fallthrough.clone()
                } else {
                    Terminator::Unreachable
                }),
                spans: if spans.iter().all(Option::is_none) {
                    Vec::new()
                } else {
                    spans
                },
            })
            .collect();
        (self.locals, blocks)
    }
}

struct Lowerer<'a> {
    ast: &'a ast::Ast,
    checked: &'a Checked,
    /// The type checker's types, plus those made by applying type arguments.
    types: Types,
    /// The type arguments of the generic code being lowered (Specification §15.3).
    subst: Vec<(u32, Ty)>,
    /// Declarations by the start of their name, which the type checker recorded.
    decls: HashMap<(FileId, u32), FnDecl<'a>>,
    /// The part of C symbols that keeps each module's names apart: empty for the entry
    /// module, `m3` for the fourth file.
    module_tags: HashMap<FileId, String>,
    /// Struct, class, interface, and enum names that more than one module declares.
    shared_names: std::collections::HashSet<String>,
    /// `lynx:core`.
    core: Option<FileId>,
    /// The copy of each generic function, class, and struct for each set of type arguments.
    fn_instances: HashMap<(FnId, Vec<Ty>), FuncId>,
    class_instances: HashMap<(DefId, Vec<Ty>), ClassId>,
    /// Classes that are not generic whose fields and method tables are built.
    built_classes: std::collections::HashSet<ClassId>,
    struct_instances: HashMap<(DefId, Vec<Ty>), StructId>,
    /// Copies of generic functions whose bodies are not lowered yet.
    pending_bodies: Vec<(FnId, FuncId, TypeMap)>,
    options: LowerOptions,
    diagnostics: Vec<Diagnostic>,
    /// The type checker's locals, by the start of their declared name.
    local_by_span: HashMap<(FileId, u32), lynx_sema::LocalId>,
    fb: FnBuilder,
    /// IR slots of the current function's Lynx variables.
    locals: HashMap<lynx_sema::LocalId, LocalId>,
    /// (break target, continue target) of the enclosing loops and switch statements;
    /// switches have no continue target of their own.
    loops: Vec<(BlockId, Option<BlockId>)>,
    program: Program,
    /// What each type-checker definition became.
    def_ir: Vec<DefIr>,
    /// The type-checker definition of each IR struct, with its type arguments.
    struct_defs: Vec<(DefId, Vec<Ty>)>,
    /// The slot holding `this` in methods and constructors.
    this: Option<LocalId>,
    /// The type of `this`, with type arguments applied.
    this_ty: Option<Ty>,
    /// Lowering a constructor, whose `return` returns `this`.
    constructor: bool,
    generated: HashMap<Generated, FuncId>,
    /// Generated functions whose bodies are not built yet.
    pending: Vec<(Generated, FuncId)>,
    /// The class of each boxed struct type, made when a struct first converts to an
    /// interface.
    boxes: HashMap<StructId, ClassId>,
    /// The IR number of each array type.
    array_ids: HashMap<Ty, ArrayId>,
    /// The IR number of each nullable value type.
    option_ids: HashMap<Ty, OptionId>,
    /// Objects of `?.` already evaluated (and known to be present), by their expression.
    receivers: HashMap<ExprId, LocalId>,
    /// The `try` statements around the code being lowered, innermost last.
    tries: Vec<TryFrame<'a>>,
    /// The current function's variables that live in a heap cell, because a closure
    /// captures them and something assigns them (Specification §18.2), with the cell's class.
    cells: HashMap<lynx_sema::LocalId, ClassId>,
    /// The class of cells holding each type: one field, `value`.
    cell_classes: HashMap<Type, ClassId>,
}

/// A `try` statement that code is inside.
#[derive(Clone, Copy)]
struct TryFrame<'a> {
    /// `loops.len()` when the statement started: a `break` or `continue` to a loop outside
    /// it leaves the statement.
    loops: usize,
    /// A handler is pushed (`TryEnter`), so every path out pops it (`TryExit`).
    protected: bool,
    /// What every path out runs.
    cleanup: Option<Cleanup<'a>>,
}

#[derive(Clone, Copy)]
enum Cleanup<'a> {
    Finally(&'a ast::Block),
    /// Closes a try-with-resources resource held in this slot.
    Close(LocalId),
}

/// Where an assignment stores, with any array, index, or object already evaluated once.
enum Place {
    /// A variable, a global or static field, or a field of `this` written by its name.
    Named(ExprId),
    Element {
        array: LocalId,
        index: LocalId,
    },
    ObjectField {
        object: LocalId,
        class: ClassId,
        field: u32,
    },
    /// A field of a struct, which changes in the place that holds the struct.
    StructField {
        base: Box<Place>,
        field: u32,
        ty: Type,
    },
}

/// The IR form of a struct, class, or interface.
#[derive(Clone, Copy, Debug)]
enum DefIr {
    Struct(StructId),
    Class(ClassId),
    Interface(InterfaceId),
    /// A generic struct or class: each set of type arguments makes its own.
    Generic,
}

/// A function the compiler writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Generated {
    /// The default `toString()` of a struct: `Name { field: value, ... }`.
    StructToString(StructId),
    /// Field-by-field `==` of a struct.
    StructEq(StructId),
    /// `hashCode()` of a struct without its own: its fields' hash codes combined.
    StructHash(StructId),
    /// `name()` of an enum value.
    EnumName(EnumId),
    /// `toString()` of an array: `[a, b, c]`.
    ArrayToString(ArrayId),
    /// `toString()` of a boxed struct: the struct's own text.
    BoxToString(StructId),
    /// An interface method of a boxed struct: unboxes the value and calls the struct's
    /// method (a type-checker function).
    BoxMethod(StructId, u32),
}

/// The declaration behind a type-checker function.
#[derive(Clone, Copy)]
enum FnDecl<'a> {
    Function(&'a ast::Function),
    Constructor(&'a ast::Constructor),
    /// The method of a lambda's class.
    Lambda(&'a [ast::LambdaParam], &'a ast::LambdaBody),
}

impl<'a> FnDecl<'a> {
    /// Each parameter's name and where it is declared.
    fn params(self) -> Vec<&'a ast::Ident> {
        match self {
            FnDecl::Function(f) => f.params.iter().map(|p| &p.name).collect(),
            FnDecl::Constructor(c) => c.params.iter().map(|p| &p.name).collect(),
            FnDecl::Lambda(params, _) => params.iter().map(|p| &p.name).collect(),
        }
    }

    fn body(self) -> Option<&'a ast::Block> {
        match self {
            FnDecl::Function(f) => f.body.as_ref(),
            FnDecl::Constructor(c) => Some(&c.body),
            FnDecl::Lambda(_, ast::LambdaBody::Block(block)) => Some(block),
            FnDecl::Lambda(_, ast::LambdaBody::Expr(_)) => None,
        }
    }

    fn has_body(self) -> bool {
        matches!(self, FnDecl::Lambda(..)) || self.body().is_some()
    }
}

impl<'a> Lowerer<'a> {
    fn unsupported(&mut self, span: Span, what: &str, phase: &str) {
        self.diagnostics.push(
            Diagnostic::error(format!("{what} cannot be compiled yet"))
                .with_code(codes::E0014)
                .with_primary(span, "not supported by the code generator yet")
                .with_note(format!("this arrives in {phase} of docs/TASKS.md")),
        );
    }

    /// The IR type of a type-checker type; `None` for types code generation cannot handle yet.
    /// A type with the current type arguments applied.
    fn concrete(&mut self, ty: Ty) -> Ty {
        if self.subst.is_empty() {
            return ty;
        }
        let map = self.subst.clone();
        self.subst_with(ty, &map)
    }

    fn subst_with(&mut self, ty: Ty, map: &[(u32, Ty)]) -> Ty {
        self.types.substitute(ty, &|id| {
            map.iter().find(|(p, _)| *p == id).map(|&(_, t)| t)
        })
    }

    /// Each type parameter of `def` with its argument in `ty`, an instance of `def`.
    fn def_map(&self, def: DefId, ty: Ty) -> Vec<(u32, Ty)> {
        self.checked.defs[def.0 as usize]
            .type_params
            .iter()
            .copied()
            .zip(self.types.args(ty).iter().copied())
            .collect()
    }

    /// `ty` (or a supertype of it) as an instance of `def`.
    fn instance_of(&mut self, ty: Ty, def: DefId) -> Option<Ty> {
        let own = DefId(self.types.def_of(ty)?);
        if own == def {
            return Some(ty);
        }
        let map = self.def_map(own, ty);
        let found = self.checked.defs[own.0 as usize]
            .supertypes
            .iter()
            .copied()
            .find(|&s| self.types.def_of(s) == Some(def.0))?;
        Some(self.subst_with(found, &map))
    }

    /// The type arguments a method of `owner` gets through a value of type `receiver`.
    fn owner_args(&mut self, receiver: Ty, owner: DefId) -> Vec<Ty> {
        if self.checked.defs[owner.0 as usize].type_params.is_empty() {
            return Vec::new();
        }
        match self.instance_of(receiver, owner) {
            Some(instance) => self.types.args(instance).to_vec(),
            None => Vec::new(),
        }
    }

    /// Every type parameter of a function: its owner's (unless static), then its own.
    fn all_type_params(&self, f: FnId) -> Vec<u32> {
        let sig = &self.checked.functions[f.0 as usize];
        let mut params = match sig.owner {
            Some(owner) if sig.kind != FnKind::Static => {
                self.checked.defs[owner.0 as usize].type_params.clone()
            }
            _ => Vec::new(),
        };
        params.extend(&sig.type_params);
        params
    }

    /// The type arguments the type checker recorded for a call or `new`, made concrete.
    fn recorded_args(&mut self, key: ExprId) -> Vec<Ty> {
        let args = self
            .checked
            .type_args
            .get(&key)
            .cloned()
            .unwrap_or_default();
        args.into_iter().map(|t| self.concrete(t)).collect()
    }

    /// The function to call for `f` with concrete type arguments: `f` itself unless it is
    /// generic, else its copy for these arguments, made the first time.
    fn func(&mut self, f: FnId, args: Vec<Ty>) -> FuncId {
        let params = self.all_type_params(f);
        if params.is_empty() {
            return FuncId(f.0);
        }
        debug_assert!(
            !args.iter().any(|&a| self.types.has_params(a)),
            "type arguments of `{}` must be concrete",
            self.checked.functions[f.0 as usize].name
        );
        if let Some(&id) = self.fn_instances.get(&(f, args.clone())) {
            return id;
        }
        let map: Vec<(u32, Ty)> = params.into_iter().zip(args.iter().copied()).collect();
        // `Box<T>` making a `Box<Box<T>>` and so on would never stop.
        if args.iter().any(|&a| self.types.depth(a) > MAX_DEPTH) {
            let sig = &self.checked.functions[f.0 as usize];
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`{}` makes generic code for ever deeper type arguments",
                    sig.name
                ))
                .with_code(codes::E0143)
                .with_primary(sig.span, "instantiated with type arguments nested too deeply")
                .with_note(format!(
                    "generics are copied for each set of type arguments, here with {} levels of nesting (Specification §15.3)",
                    MAX_DEPTH
                )),
            );
            self.fn_instances.insert((f, args), FuncId(f.0));
            return FuncId(f.0);
        }
        let id = FuncId(self.program.functions.len() as u32);
        self.fn_instances.insert((f, args.clone()), id);
        let function = self.signature(f, &map, &args);
        self.program.functions.push(function);
        let decl = self
            .decls
            .get(&at(self.checked.functions[f.0 as usize].span))
            .copied();
        let sig = &self.checked.functions[f.0 as usize];
        if (sig.implicit && !sig.is_abstract) || decl.is_some_and(|d| d.has_body()) {
            self.pending_bodies.push((f, id, map));
        }
        id
    }

    fn ir_type(&mut self, ty: Ty) -> Option<Type> {
        let ty = self.concrete(ty);
        match self.types.kind(ty).clone() {
            TyKind::Struct { .. } => return Some(Type::Struct(self.struct_for(ty))),
            TyKind::Class { .. } | TyKind::Interface { .. } => return Some(Type::Object),
            TyKind::Enum { id, .. } => return Some(Type::Enum(EnumId(id))),
            TyKind::Array(element) => {
                if let Some(&id) = self.array_ids.get(&ty) {
                    return Some(Type::Array(id));
                }
                let element = self.ir_type(element)?;
                let id = ArrayId(self.program.arrays.len() as u32);
                self.program.arrays.push(element);
                self.array_ids.insert(ty, id);
                return Some(Type::Array(id));
            }
            // Nullable objects and arrays use the null pointer; other values get an option.
            TyKind::Nullable(inner) => {
                if let Some(&id) = self.option_ids.get(&ty) {
                    return Some(Type::Option(id));
                }
                let value = self.ir_type(inner)?;
                if matches!(value, Type::Object | Type::Array(_)) {
                    return Some(value);
                }
                let id = OptionId(self.program.options.len() as u32);
                self.program.options.push(value);
                self.option_ids.insert(ty, id);
                return Some(Type::Option(id));
            }
            _ => {}
        }
        Some(match self.types.primitive(ty)? {
            P::Void => Type::Void,
            P::Boolean => Type::Bool,
            P::Byte => Type::I8,
            P::Short => Type::I16,
            P::Integer => Type::I32,
            P::Long | P::Isize => Type::I64,
            P::Ubyte => Type::U8,
            P::Ushort => Type::U16,
            P::Uinteger => Type::U32,
            P::Ulong | P::Usize => Type::U64,
            P::Float => Type::F32,
            P::Double => Type::F64,
            P::Character => Type::Char,
            P::String => Type::Str,
        })
    }

    /// The IR struct of a concrete struct type.
    fn struct_for(&mut self, ty: Ty) -> StructId {
        let def = DefId(self.types.def_of(ty).expect("a struct type"));
        if let DefIr::Struct(id) = self.def_ir[def.0 as usize] {
            return id;
        }
        let args = self.types.args(ty).to_vec();
        if let Some(&id) = self.struct_instances.get(&(def, args.clone())) {
            return id;
        }
        let id = StructId(self.program.structs.len() as u32);
        self.struct_instances.insert((def, args.clone()), id);
        self.struct_defs.push((def, args));
        self.program.structs.push(StructDef {
            name: self.types.display(ty),
            fields: Vec::new(),
        });
        self.fill_struct(id);
        id
    }

    /// The fields of an IR struct, with its type arguments applied.
    fn fill_struct(&mut self, id: StructId) {
        let (def, args) = self.struct_defs[id.0 as usize].clone();
        let map: Vec<(u32, Ty)> = self.checked.defs[def.0 as usize]
            .type_params
            .iter()
            .copied()
            .zip(args)
            .collect();
        let saved = std::mem::replace(&mut self.subst, map);
        let fields: Vec<(String, Ty)> = self.checked.defs[def.0 as usize]
            .fields
            .iter()
            .map(|f| (f.name.clone(), f.ty))
            .collect();
        let fields = fields
            .into_iter()
            .map(|(name, ty)| FieldDef {
                name,
                ty: self.ir_type(ty).unwrap_or(Type::Void),
            })
            .collect();
        self.subst = saved;
        self.program.structs[id.0 as usize].fields = fields;
    }

    /// The IR class of a concrete class type.
    fn class_for(&mut self, ty: Ty) -> ClassId {
        let def = DefId(self.types.def_of(ty).expect("a class type"));
        if let DefIr::Class(id) = self.def_ir[def.0 as usize] {
            return id;
        }
        let args = self.types.args(ty).to_vec();
        if let Some(&id) = self.class_instances.get(&(def, args.clone())) {
            return id;
        }
        let id = ClassId(self.program.classes.len() as u32);
        self.class_instances.insert((def, args), id);
        self.program.classes.push(ClassDef {
            name: self.types.display(ty),
            parent: None,
            fields: Vec::new(),
            vtable: Vec::new(),
            itables: Vec::new(),
            is_abstract: self.checked.defs[def.0 as usize].is_abstract,
        });
        self.build_class(ty, id);
        id
    }

    /// Builds a class that is not generic, once. Other definitions are left alone.
    fn build_plain_class(&mut self, def: DefId) {
        let DefIr::Class(class) = self.def_ir[def.0 as usize] else {
            return;
        };
        if self.built_classes.insert(class) {
            let ty = self.checked.defs[def.0 as usize].ty;
            self.build_class(ty, class);
        }
    }

    /// The class of the value `this` in the code being lowered.
    fn this_type(&mut self, def: DefId) -> Ty {
        let ty = self.checked.defs[def.0 as usize].ty;
        self.concrete(ty)
    }

    /// A class's parent, fields (inherited first, then captures), and method tables, for
    /// the concrete class type `ty`.
    fn build_class(&mut self, ty: Ty, class: ClassId) {
        let def = DefId(self.types.def_of(ty).expect("a class type"));
        let info = &self.checked.defs[def.0 as usize];
        let parent_ty = info.parent_ty;
        let map = self.def_map(def, ty);
        let parent = match parent_ty {
            Some(p) => {
                let p = self.subst_with(p, &map);
                Some(self.class_for(p))
            }
            None => None,
        };
        // A subclass starts with its superclass's fields, so that one is built first, even
        // when it is declared later in the program.
        if let Some(p) = parent_ty.and_then(|p| self.types.def_of(p)) {
            self.build_plain_class(DefId(p));
        }
        let mut fields = match parent {
            Some(p) => self.program.classes[p.0 as usize].fields.clone(),
            None => Vec::new(),
        };
        // A parent's fields include its captures only for closure classes, which are final.
        let saved = std::mem::replace(&mut self.subst, map);
        let own: Vec<(String, Ty)> = self.checked.defs[def.0 as usize]
            .fields
            .iter()
            .map(|f| (f.name.clone(), f.ty))
            .collect();
        for (name, field_ty) in own {
            let ty = self.ir_type(field_ty).unwrap_or(Type::Void);
            fields.push(FieldDef { name, ty });
        }
        let captures = self.checked.defs[def.0 as usize].captures.clone();
        for local in captures {
            let info = &self.checked.locals[local.0 as usize];
            let (name, local_ty) = (info.name.clone(), info.ty);
            let ty = if self.is_cell(local) {
                Type::Object
            } else {
                self.ir_type(local_ty)
                    .expect("checked local types are supported")
            };
            fields.push(FieldDef { name, ty });
        }
        self.subst = saved;
        let slots = self.checked.defs[def.0 as usize].vtable.clone();
        let mut vtable = Vec::new();
        for f in slots {
            vtable.push(self.method_for(ty, f));
        }
        let itables = self.ir_itables(def, ty);
        let out = &mut self.program.classes[class.0 as usize];
        out.parent = parent;
        out.fields = fields;
        out.vtable = vtable;
        out.itables = itables;
    }

    /// The copy of method `f` that runs for values of the concrete type `ty`, unless it is
    /// abstract.
    fn method_for(&mut self, ty: Ty, f: FnId) -> Option<FuncId> {
        let sig = &self.checked.functions[f.0 as usize];
        if sig.is_abstract {
            return None;
        }
        let args = match sig.owner {
            Some(owner) => self.owner_args(ty, owner),
            None => Vec::new(),
        };
        Some(self.func(f, args))
    }

    /// The IR class of `owner`, as seen through a value of type `object` (or through
    /// `this` when `object` is `None`): field types depend on its type arguments.
    fn owner_class(&mut self, object: Option<ExprId>, owner: DefId) -> ClassId {
        let instance = self.owner_instance(object, owner);
        self.class_for(instance)
    }

    fn owner_struct(&mut self, object: Option<ExprId>, owner: DefId) -> StructId {
        let instance = self.owner_instance(object, owner);
        self.struct_for(instance)
    }

    fn owner_instance(&mut self, object: Option<ExprId>, owner: DefId) -> Ty {
        let seen = match object {
            Some(object) => self.checked.expr_types.get(&object).copied(),
            None => self.this_ty,
        };
        let fallback = self.checked.defs[owner.0 as usize].ty;
        let ty = self.concrete(seen.unwrap_or(fallback));
        let ty = match self.types.kind(ty) {
            TyKind::Nullable(inner) => *inner,
            _ => ty,
        };
        match self.instance_of(ty, owner) {
            Some(instance) => instance,
            None => self.concrete(fallback),
        }
    }

    /// `Object`'s IR class.
    fn object_class(&self) -> ClassId {
        match self.def_ir[0] {
            DefIr::Class(id) => id,
            other => unreachable!("`Object` is a class, not {other:?}"),
        }
    }

    /// The program's real entry for `async main`: it calls `main` and waits for its task,
    /// running the event loop until the task finishes (Specification §21.2).
    fn async_main(&mut self, main: FuncId, ret: Ty) -> (FuncId, bool) {
        let task = self.concrete(ret);
        let value = self.task_value(task);
        let wait = self.task_method(task, "wait", 0);
        let declared = &self.program.functions[main.0 as usize];
        let params = declared.params.clone();
        let mut locals: Vec<LocalDecl> = declared.locals[..params.len()].to_vec();
        locals.push(LocalDecl {
            ty: Type::Object,
            name: None,
        });
        let task_local = LocalId(locals.len() as u32 - 1);
        // `wait()` returns `__Void` for `Task<void>`, which the wrapper does not return.
        locals.push(LocalDecl {
            ty: self.program.functions[wait.0 as usize].ret,
            name: None,
        });
        let raw = LocalId(locals.len() as u32 - 1);
        let result = (value != Type::Void).then_some(raw);
        let wrapper = FuncId(self.program.functions.len() as u32);
        self.program.functions.push(Function {
            name: "main".to_string(),
            symbol: "lx__async_main".to_string(),
            params: params.clone(),
            ret: value,
            locals,
            blocks: vec![Block {
                insts: vec![
                    Inst::Call {
                        dst: Some(task_local),
                        func: main,
                        args: params,
                    },
                    Inst::Call {
                        dst: Some(raw),
                        func: wait,
                        args: vec![task_local],
                    },
                ],
                terminator: Terminator::Return(result),
                spans: Vec::new(),
            }],
            native: false,
            is_abstract: false,
            span: None,
        });
        (wrapper, value == Type::I32)
    }

    /// A class, interface, or struct that lynx:core declares.
    fn core_def(&self, name: &str) -> DefId {
        let index = self
            .checked
            .defs
            .iter()
            .position(|d| d.name == name && Some(d.span.file) == self.core)
            .unwrap_or_else(|| panic!("lynx:core declares `{name}`"));
        DefId(index as u32)
    }

    /// A method of lynx:core's `Task<T>`, for the task type `task` (Specification §21).
    fn task_method(&mut self, task: Ty, name: &str, params: usize) -> FuncId {
        let def = self.core_def("Task");
        let info = &self.checked.defs[def.0 as usize];
        let candidates = if name == "Task" {
            info.constructors.clone()
        } else {
            info.methods.get(name).cloned().unwrap_or_default()
        };
        let f = candidates
            .into_iter()
            .find(|f| self.checked.functions[f.0 as usize].params.len() == params)
            .unwrap_or_else(|| panic!("lynx:core's `Task` has `{name}` with {params} parameters"));
        self.method_for(task, f)
            .expect("`Task`'s methods have bodies")
    }

    /// The IR type of a task's value: `Void` for `Task<void>`.
    fn task_value(&mut self, task: Ty) -> Type {
        let task = self.concrete(task);
        let arg = match self.types.kind(task) {
            TyKind::Class { args, .. } => args[0],
            other => unreachable!("checked: a task, found {other:?}"),
        };
        match self.types.kind(arg) {
            TyKind::Class { name, .. } if name == "__Void" => Type::Void,
            _ => self
                .ir_type(arg)
                .expect("checked task values have supported types"),
        }
    }

    fn ir_interface(&self, def: DefId) -> InterfaceId {
        match self.def_ir[def.0 as usize] {
            DefIr::Interface(id) => id,
            other => unreachable!("definition {} is not an interface: {other:?}", def.0),
        }
    }

    fn is_class(&self, def: DefId) -> bool {
        self.checked.defs[def.0 as usize].kind == DefKind::Class
    }

    /// Classes and interfaces: their values are references to objects.
    fn is_reference(&self, def: DefId) -> bool {
        self.checked.defs[def.0 as usize].kind != DefKind::Struct
    }

    /// A type-checker method table as IR, for values of the concrete type `ty`: abstract
    /// methods leave their slot empty.
    fn ir_itables(&mut self, def: DefId, ty: Ty) -> Vec<(InterfaceId, Vec<Option<FuncId>>)> {
        let tables = self.checked.defs[def.0 as usize].itables.clone();
        let mut out = Vec::new();
        for (interface, slots) in tables {
            let mut row = Vec::new();
            for slot in slots {
                row.push(match slot {
                    Some(f) => self.method_for(ty, f),
                    None => None,
                });
            }
            out.push((self.ir_interface(interface), row));
        }
        out
    }

    /// Fields of a class's superclasses, which come first in its objects.
    fn inherited_fields(&self, def: DefId) -> u32 {
        let mut count = 0;
        let mut current = self.checked.defs[def.0 as usize].parent;
        while let Some(d) = current {
            count += self.checked.defs[d.0 as usize].fields.len() as u32;
            current = self.checked.defs[d.0 as usize].parent;
        }
        count
    }

    fn expr_type(&mut self, id: ExprId) -> Type {
        let ty = self.checked.expr_types[&id];
        self.ir_type(ty)
            .expect("checked expressions have supported types")
    }

    fn overflow(&self) -> Overflow {
        if self.options.overflow_checks {
            Overflow::Trap
        } else {
            Overflow::Wrap
        }
    }

    /// A type's part of a mangled symbol. Struct, class, and enum names get a prefix and
    /// length, so they never look like a primitive's code or run into the next part.
    fn type_code(&mut self, ty: Ty) -> String {
        let named = |prefix: char, name: &str| format!("{prefix}{}{name}", name.len());
        let ty = self.concrete(ty);
        let kind = self.types.kind(ty).clone();
        // Type arguments follow the name: `C3BoxG_i32_E`.
        let with_args = |lowerer: &mut Self, base: String, args: &[Ty]| {
            if args.is_empty() {
                return base;
            }
            let codes: Vec<String> = args.iter().map(|&a| lowerer.type_code(a)).collect();
            format!("{base}G_{}_E", codes.join("_"))
        };
        // Two modules may each declare a `Logger`: their codes add the declaration's number.
        let unique = |lowerer: &Self, code: String, name: &str, id: u32| {
            if lowerer.shared_names.contains(name) {
                format!("{code}_{id}")
            } else {
                code
            }
        };
        match kind {
            TyKind::Struct { name, args, id } => {
                let code = unique(self, named('S', &name), &name, id);
                with_args(self, code, &args)
            }
            TyKind::Class { name, args, id } | TyKind::Interface { name, args, id } => {
                let code = unique(self, named('C', &name), &name, id);
                with_args(self, code, &args)
            }
            TyKind::Enum { name, id } => unique(self, named('E', &name), &name, id),
            TyKind::Array(element) => format!("A{}", self.type_code(element)),
            TyKind::Nullable(inner) => format!("N{}", self.type_code(inner)),
            // These share their IR type with `long` and `ulong`, but not their overloads.
            TyKind::Primitive(P::Isize) => "isize".to_string(),
            TyKind::Primitive(P::Usize) => "usize".to_string(),
            _ => self.ir_type(ty).map_or("void", |t| t.name()).to_string(),
        }
    }

    fn program(&mut self, module: &'a ast::Module) -> Program {
        let checked = self.checked;
        // Structs and classes get IR numbers of their own; generic ones get one per set of
        // type arguments, when first used. Interfaces are one each: method tables are found
        // by the interface alone, and a class implements a generic interface only once.
        for (index, def) in checked.defs.iter().enumerate() {
            let generic = !def.type_params.is_empty();
            self.def_ir.push(match def.kind {
                DefKind::Interface => {
                    self.program.interfaces.push(InterfaceDef {
                        name: def.name.clone(),
                    });
                    DefIr::Interface(InterfaceId(self.program.interfaces.len() as u32 - 1))
                }
                _ if generic => DefIr::Generic,
                DefKind::Struct => {
                    self.struct_defs.push((DefId(index as u32), Vec::new()));
                    self.program.structs.push(StructDef {
                        name: def.name.clone(),
                        fields: Vec::new(),
                    });
                    DefIr::Struct(StructId(self.struct_defs.len() as u32 - 1))
                }
                DefKind::Class => {
                    self.program.classes.push(ClassDef {
                        name: def.name.clone(),
                        parent: None,
                        fields: Vec::new(),
                        vtable: Vec::new(),
                        itables: Vec::new(),
                        is_abstract: def.is_abstract,
                    });
                    DefIr::Class(ClassId(self.program.classes.len() as u32 - 1))
                }
            });
        }
        for index in 0..self.program.structs.len() {
            self.fill_struct(StructId(index as u32));
        }
        self.program.enums = checked
            .enums
            .iter()
            .map(|e| EnumDef {
                name: e.name.clone(),
                constants: e.constants.clone(),
            })
            .collect();

        // Declarations by the start of their name, which the type checker recorded.
        for item in &module.items {
            match item {
                ast::Item::Decl {
                    decl: ast::Decl::Function(f),
                    ..
                } => {
                    self.decls.insert(at(f.name.span), FnDecl::Function(f));
                }
                ast::Item::Decl {
                    decl: ast::Decl::Struct(d) | ast::Decl::Class(d) | ast::Decl::Interface(d),
                    ..
                } => {
                    for member in &d.members {
                        match member {
                            ast::Member::Method(f) => {
                                self.decls.insert(at(f.name.span), FnDecl::Function(f));
                            }
                            ast::Member::Constructor(c) => {
                                self.decls.insert(at(c.name.span), FnDecl::Constructor(c));
                            }
                            ast::Member::Field(_) => {}
                        }
                    }
                }
                _ => {}
            }
        }
        // Lambdas and the methods of anonymous classes.
        let ast = self.ast;
        for &expr in checked.closures.keys() {
            match &ast[expr].kind {
                ExprKind::Lambda { params, body } => {
                    self.decls
                        .insert(at(ast[expr].span), FnDecl::Lambda(params, body));
                }
                ExprKind::New {
                    body: Some(members),
                    ..
                } => {
                    for member in members {
                        if let ast::Member::Method(f) = member {
                            self.decls.insert(at(f.name.span), FnDecl::Function(f));
                        }
                    }
                }
                _ => unreachable!("closures are lambdas and anonymous classes"),
            }
        }

        // Signatures first, so calls can refer to any function. A generic function gets a
        // placeholder here; its copies come after.
        let mut bodies = Vec::new();
        for (index, sig) in checked.functions.iter().enumerate() {
            let id = FnId(index as u32);
            if !self.all_type_params(id).is_empty() {
                self.program.functions.push(Function {
                    name: sig.name.clone(),
                    symbol: format!("lx__generic{index}"),
                    params: Vec::new(),
                    ret: Type::Void,
                    locals: Vec::new(),
                    blocks: Vec::new(),
                    native: false,
                    is_abstract: true,
                    span: None,
                });
                continue;
            }
            let function = self.signature(id, &[], &[]);
            self.program.functions.push(function);
            let decl = (!sig.implicit).then(|| self.decls[&at(sig.span)]);
            if (sig.implicit && !sig.is_abstract) || decl.is_some_and(|d| d.has_body()) {
                bodies.push(id);
            }
        }
        for index in 0..checked.defs.len() {
            self.build_plain_class(DefId(index as u32));
        }

        self.globals();

        // `async main` runs under a synchronous `main` that waits for its task.
        let async_main = checked
            .functions
            .iter()
            .position(|f| {
                f.name == "main"
                    && f.kind == FnKind::Function
                    && f.span.file == module.file
                    && f.is_async
            })
            .map(|index| self.async_main(FuncId(index as u32), checked.functions[index].ret));

        for id in bodies {
            if self.diagnostics.is_empty() {
                self.function(id, FuncId(id.0), Vec::new());
            }
        }
        loop {
            if let Some((f, id, map)) = self.pending_bodies.pop() {
                if self.diagnostics.is_empty() {
                    self.function(f, id, map);
                }
            } else if let Some((generated, id)) = self.pending.pop() {
                self.generate(generated, id);
            } else {
                break;
            }
        }

        // The exception hooks of lynx:core, which is not the program's own file.
        let core_function = |name: &str| {
            checked
                .functions
                .iter()
                .position(|f| f.name == name && Some(f.span.file) == module.core)
                .map(|index| FuncId(index as u32))
        };
        self.program.raise = core_function("__raise");
        self.program.uncaught = core_function("__reportUncaught");
        self.program.run_thread = checked
            .functions
            .iter()
            .position(|f| f.name == "__runThread" && module.library.contains(&f.span.file))
            .map(|index| FuncId(index as u32));
        self.program.traces = self.options.overflow_checks;
        self.program.entry = checked
            .functions
            .iter()
            .position(|f| {
                f.name == "main" && f.kind == FnKind::Function && f.span.file == module.file
            })
            .map(|index| match async_main {
                Some((wrapper, exit_code)) => Entry {
                    func: wrapper,
                    returns_exit_code: exit_code,
                    takes_args: !self.program.functions[index].params.is_empty(),
                },
                None => Entry {
                    func: FuncId(index as u32),
                    returns_exit_code: self.program.functions[index].ret == Type::I32,
                    takes_args: !self.program.functions[index].params.is_empty(),
                },
            });
        std::mem::take(&mut self.program)
    }

    /// Top-level variables and static fields. Constants become static initial values; other
    /// initializers run in a synthetic init function before `main`.
    fn globals(&mut self) {
        let mut dynamic = Vec::new();
        for (index, global) in self.checked.globals.iter().enumerate() {
            let Some(ty) = self.ir_type(global.ty) else {
                self.unsupported(global.span, "top-level variables of this type", "Phase 9");
                continue;
            };
            let constant = global.constant.as_ref().and_then(|c| const_for(c, ty));
            // A struct without an initializer still runs its fields' initializers.
            if constant.is_none() && (global.init.is_some() || matches!(ty, Type::Struct(_))) {
                dynamic.push((GlobalId(index as u32), global.init, global.ty));
            }
            let tag = self
                .module_tags
                .get(&global.span.file)
                .cloned()
                .unwrap_or_default();
            let symbol = match global.owner {
                Some(owner) => {
                    let owner = &self.checked.defs[owner.0 as usize].name;
                    let field = global.name.rsplit('.').next().expect("static field name");
                    format!("lx{tag}_g_{}{owner}_{field}", owner.len())
                }
                None => format!("lx{tag}_g_{}", global.name),
            };
            self.program.globals.push(Global {
                name: global.name.clone(),
                symbol,
                ty,
                init: constant,
            });
        }
        // Initializers run in the order the type checker worked out (Specification §19.6).
        let position = |global: GlobalId| {
            self.checked
                .init_order
                .iter()
                .position(|g| g.0 == global.0)
                .unwrap_or(usize::MAX)
        };
        dynamic.sort_by_key(|&(global, _, _)| position(global));
        if !dynamic.is_empty() && self.diagnostics.is_empty() {
            self.begin_function();
            for (global, init, ty) in dynamic {
                let value = match init {
                    Some(init) => self.value(init),
                    None => self.default_of(ty),
                };
                self.fb.emit(Inst::StoreGlobal { global, src: value });
            }
            let (locals, blocks) = std::mem::take(&mut self.fb).finish(Terminator::Return(None));
            self.program.init = Some(FuncId(self.program.functions.len() as u32));
            self.program.functions.push(Function {
                name: "<init>".to_string(),
                symbol: "lx__init".to_string(),
                params: Vec::new(),
                ret: Type::Void,
                locals,
                blocks,
                native: false,
                is_abstract: false,
                span: None,
            });
        }
    }

    /// Resets the per-function state and opens the entry block.
    /// The IR signature of function `f` with type arguments `map` (`args` in order): its
    /// parameter slots, with `this` first for methods and class constructors.
    fn signature(&mut self, f: FnId, map: &[(u32, Ty)], args: &[Ty]) -> Function {
        let checked = self.checked;
        let sig = &checked.functions[f.0 as usize];
        let saved = std::mem::replace(&mut self.subst, map.to_vec());
        let decl = (!sig.implicit).then(|| self.decls[&at(sig.span)]);
        let param_names: Vec<String> = match decl {
            Some(decl) => decl.params().iter().map(|p| p.name.clone()).collect(),
            None => Vec::new(),
        };
        let mut param_types = Vec::new();
        for (i, &ty) in sig.params.iter().enumerate() {
            match self.ir_type(ty) {
                Some(t) => param_types.push(t),
                None => {
                    let span = decl.map_or(sig.span, |d| d.params()[i].span);
                    self.unsupported(span, "parameters of this type", "a later phase");
                    param_types.push(Type::Void);
                }
            }
        }
        let owner = sig.owner;
        let class_owner = owner.filter(|&o| self.is_class(o));
        // Class constructors initialize an object that `new` allocated.
        let ret = if sig.kind == FnKind::Constructor && class_owner.is_some() {
            Type::Void
        } else {
            self.ir_type(sig.ret).unwrap_or(Type::Void)
        };
        let native =
            matches!(decl, Some(FnDecl::Function(f)) if f.modifiers.has(ast::Modifier::Native));
        let codes: Vec<String> = sig.params.iter().map(|&t| self.type_code(t)).collect();
        let mut codes = codes.join("_");
        let mut type_suffix = String::new();
        if !args.is_empty() {
            let arg_codes: Vec<String> = args.iter().map(|&t| self.type_code(t)).collect();
            codes = format!("{codes}__G_{}", arg_codes.join("_"));
            let shown: Vec<String> = args.iter().map(|&t| self.types.display(t)).collect();
            type_suffix = format!("<{}>", shown.join(", "));
        }
        let owner_name = owner.map(|o| checked.defs[o.0 as usize].name.clone());
        // Each module's names are its own: `lxm2_helper__` and `lx_helper__` differ.
        let tag = self
            .module_tags
            .get(&sig.span.file)
            .cloned()
            .unwrap_or_default();
        let symbol = match (sig.kind, &owner_name) {
            (FnKind::Function, _) if native => sig.name.clone(),
            // Closure classes are numbered: `lambda#3`, `Runnable#4`.
            (_, Some(o)) if o.contains('#') => {
                let number = o.rsplit('#').next().unwrap_or_default();
                format!("lxc_{number}_{}__{codes}", sig.name)
            }
            (FnKind::Function, _) => format!("lx{tag}_{}__{codes}", sig.name),
            // The owner's length keeps these apart from top-level names.
            (FnKind::Constructor, Some(o)) => format!("lx{tag}_{}{o}_new__{codes}", o.len()),
            (_, Some(o)) => format!("lx{tag}_{}{o}_{}__{codes}", o.len(), sig.name),
            (_, None) => unreachable!("methods have an owner"),
        };
        let name = match (sig.kind, &owner_name) {
            (FnKind::Method | FnKind::Static, Some(o)) => format!("{o}.{}{type_suffix}", sig.name),
            (FnKind::Constructor, Some(o)) => format!("{o}.new{type_suffix}"),
            _ => format!("{}{type_suffix}", sig.name),
        };
        // Every function gets its parameter slots here, including `native` and abstract
        // ones, which have no body to lower. Bodies recreate the same slots first.
        let mut locals = Vec::new();
        let takes_this = sig.kind == FnKind::Method
            || (sig.kind == FnKind::Constructor && class_owner.is_some());
        if takes_this {
            let owner = owner.expect("methods have an owner");
            let ty = if self.is_reference(owner) {
                Type::Object
            } else {
                let this = self.this_type(owner);
                Type::Struct(self.struct_for(this))
            };
            locals.push(LocalDecl {
                ty,
                name: Some("this".to_string()),
            });
        }
        locals.extend(param_types.iter().enumerate().map(|(i, &ty)| LocalDecl {
            ty,
            name: param_names.get(i).cloned(),
        }));
        self.subst = saved;
        Function {
            name,
            symbol,
            params: (0..locals.len() as u32).map(LocalId).collect(),
            ret,
            locals,
            blocks: Vec::new(),
            native,
            is_abstract: sig.is_abstract,
            span: Some(sig.span),
        }
    }

    fn begin_function(&mut self) {
        self.fb = FnBuilder::default();
        self.locals.clear();
        self.loops.clear();
        self.this = None;
        self.this_ty = None;
        self.constructor = false;
        self.tries.clear();
        self.cells.clear();
        self.fb.block();
    }

    /// Lowers a function's body. `decl` is `None` for the ones the compiler writes:
    /// `Object`'s methods and implicit constructors.
    fn function(&mut self, id: FnId, func: FuncId, map: Vec<(u32, Ty)>) {
        self.begin_function();
        self.subst = map;
        let sig = &self.checked.functions[id.0 as usize];
        let decl = (!sig.implicit).then(|| self.decls[&at(sig.span)]);
        let owner = sig.owner;
        let class_owner = owner.filter(|&o| self.is_class(o));
        // The body's builder recreates the parameter slots as its first locals.
        let declared: Vec<LocalDecl> = self.program.functions[func.0 as usize].locals.clone();
        let params: Vec<LocalId> = declared
            .iter()
            .map(|l| self.fb.local(l.ty, l.name.clone()))
            .collect();
        let takes_this = params.len() > sig.params.len();
        if takes_this {
            self.bind_this(sig.this, params[0]);
            let owner = owner.expect("methods have an owner");
            self.this_ty = Some(self.this_type(owner));
        }
        if let Some(decl) = decl {
            let offset = usize::from(takes_this);
            for (i, param) in decl.params().iter().enumerate() {
                let sema_local = self.local_by_span[&at(param.span)];
                if self.is_cell(sema_local) {
                    // A parameter that closures share moves to a cell.
                    let ty = self.fb.locals[params[i + offset].0 as usize].ty;
                    self.declare(sema_local, ty, Some(param.name.clone()));
                    self.init_local(sema_local, Some(params[i + offset]));
                } else {
                    self.locals.insert(sema_local, params[i + offset]);
                }
            }
        }
        // A closure's method starts by taking what the closure captured out of its object.
        if let Some(owner) = owner {
            let captures = &self.checked.defs[owner.0 as usize].captures;
            if !captures.is_empty() {
                let this = self.this_type(owner);
                let class = self.class_for(this);
                let base = self.inherited_fields(owner)
                    + self.checked.defs[owner.0 as usize].fields.len() as u32;
                for (i, &local) in captures.iter().enumerate() {
                    let field = base + i as u32;
                    let ty = self.program.classes[class.0 as usize].fields[field as usize].ty;
                    let name = self.checked.locals[local.0 as usize].name.clone();
                    let slot = self.fb.local(ty, Some(name));
                    self.fb.emit(Inst::GetField {
                        dst: slot,
                        object: params[0],
                        class,
                        field,
                    });
                    self.locals.insert(local, slot);
                    if self.is_cell(local) {
                        let value_ty = self
                            .ir_type(self.checked.locals[local.0 as usize].ty)
                            .expect("checked local types are supported");
                        let cell = self.cell_class(value_ty);
                        self.cells.insert(local, cell);
                    }
                }
            }
        }
        if let Some(FnDecl::Lambda(..)) = decl {
            // `this` in a lambda is the enclosing method's (Specification §18.2).
            let owner = owner.expect("lambda methods have an owner");
            let this = self.checked.defs[owner.0 as usize]
                .captures
                .iter()
                .copied()
                .find(|&l| self.checked.locals[l.0 as usize].name == "this");
            self.this = this.map(|l| self.locals[&l]);
            self.this_ty = match this {
                Some(l) => Some(self.concrete(self.checked.locals[l.0 as usize].ty)),
                None => None,
            };
        }
        let is_constructor = sig.kind == FnKind::Constructor;
        let mut skip_first = false;
        match (is_constructor, class_owner) {
            (true, Some(class)) => {
                // A class constructor runs `this(...)`, or `super(...)` (written or implicit)
                // and then the field initializers, before the rest of its body.
                let first = decl
                    .and_then(|d| d.body())
                    .and_then(|body| body.stmts.first().copied())
                    .filter(|&stmt| self.constructor_call(stmt).is_some());
                let calls_this =
                    first.is_some_and(|stmt| self.constructor_call(stmt) == Some(false));
                match first {
                    Some(stmt) => {
                        self.stmt(stmt);
                        skip_first = true;
                    }
                    None => self.implicit_super(class),
                }
                if !calls_this {
                    self.field_initializers(class);
                }
            }
            (true, None) => {
                // `this` starts with every field's initializer or default value.
                let owner = owner.expect("constructors have an owner");
                let this = self.this_type(owner);
                let this = Type::Struct(self.struct_for(this));
                let slot = self.fb.local(this, Some("this".to_string()));
                let initial = self.default_of(sig.ret);
                self.fb.emit(Inst::Copy {
                    dst: slot,
                    src: initial,
                });
                self.bind_this(sig.this, slot);
                self.constructor = true;
            }
            _ => {}
        }
        match decl.and_then(|d| d.body()) {
            _ if matches!(decl, Some(FnDecl::Lambda(_, ast::LambdaBody::Expr(_)))) => {
                let Some(FnDecl::Lambda(_, ast::LambdaBody::Expr(expr))) = decl else {
                    unreachable!("matched above")
                };
                let value = self.expr(*expr);
                let ret = self.program.functions[func.0 as usize].ret;
                let value = value.filter(|_| ret != Type::Void);
                self.fb.terminate(Terminator::Return(value));
            }
            Some(body) => {
                let stmts = &body.stmts[usize::from(skip_first)..];
                for &stmt in stmts {
                    self.stmt(stmt);
                }
            }
            None if sig.kind == FnKind::Method => {
                // `Object.toString()`, `Object.hashCode()`, and `Object.equals(other)`, which
                // compares identity.
                let this = params[0];
                let (ty, inst) = match sig.name.as_str() {
                    "toString" => {
                        let dst = self.temp(Type::Str);
                        (dst, Inst::ObjectToString { dst, object: this })
                    }
                    "hashCode" => {
                        let dst = self.temp(Type::I32);
                        (dst, Inst::IdentityHash { dst, object: this })
                    }
                    _ => {
                        let dst = self.temp(Type::Bool);
                        let other = params[1];
                        (
                            dst,
                            Inst::Binary {
                                dst,
                                op: BinOp::Eq,
                                lhs: this,
                                rhs: other,
                                overflow: Overflow::Wrap,
                            },
                        )
                    }
                };
                self.fb.emit(inst);
                self.fb.terminate(Terminator::Return(Some(ty)));
            }
            None => {} // an implicit constructor: the initialization above is all of it
        }
        // An `async` function's body returns its task's value (Specification §21.1).
        let task = self.checked.functions[id.0 as usize]
            .is_async
            .then(|| self.concrete(self.checked.functions[id.0 as usize].ret));
        let ret = match task {
            Some(task) => self.task_value(task),
            None => self.program.functions[func.0 as usize].ret,
        };
        let fallthrough = if self.constructor {
            Terminator::Return(self.this)
        } else if ret == Type::Void {
            Terminator::Return(None)
        } else {
            // The type checker proved every path returns.
            Terminator::Unreachable
        };
        let (locals, blocks) = std::mem::take(&mut self.fb).finish(fallthrough);
        let out = &mut self.program.functions[func.0 as usize];
        out.params = params;
        out.locals = locals;
        out.blocks = blocks;
        if let Some(task) = task {
            let info = crate::asyncs::AsyncFn {
                func,
                value: ret,
                task_class: self.class_for(task),
                task_new: self.task_method(task, "Task", 0),
                complete: self.task_method(task, "complete", usize::from(ret != Type::Void)),
                fail: self.task_method(task, "fail", 1),
                resumable: self.ir_interface(self.core_def("__Resumable")),
                object: self.object_class(),
            };
            crate::asyncs::asyncify(&mut self.program, info);
        }
        self.subst.clear();
    }

    /// `Some(true)` for a `super(...)` statement, `Some(false)` for `this(...)`.
    fn constructor_call(&self, stmt: StmtId) -> Option<bool> {
        let StmtKind::Expr(expr) = &self.ast[stmt].kind else {
            return None;
        };
        let ExprKind::Call { callee, .. } = &self.ast[*expr].kind else {
            return None;
        };
        match self.ast[*callee].kind {
            ExprKind::Super => Some(true),
            ExprKind::This => Some(false),
            _ => None,
        }
    }

    /// The superclass constructor without parameters, called on `this`.
    fn implicit_super(&mut self, class: DefId) {
        let Some(parent) = self.checked.defs[class.0 as usize].parent else {
            return;
        };
        let this_ty = self.this_type(class);
        let args = self.owner_args(this_ty, parent);
        let constructor = self.checked.defs[parent.0 as usize]
            .constructors
            .iter()
            .copied()
            .find(|&c| self.checked.functions[c.0 as usize].params.is_empty())
            .expect("checked: the superclass has a constructor without parameters");
        let this = self.this.expect("constructors have `this`");
        let func = self.func(constructor, args);
        self.fb.emit(Inst::Call {
            dst: None,
            func,
            args: vec![this],
        });
    }

    /// Stores each field's initializer, or its type's default, into a new object. Fields of
    /// types without a default are left for the constructor to assign.
    fn field_initializers(&mut self, class: DefId) {
        let base = self.inherited_fields(class);
        let this_ty = self.this_type(class);
        let ir_class = self.class_for(this_ty);
        let this = self.this.expect("constructors have `this`");
        let fields: Vec<(Option<ExprId>, Ty)> = self.checked.defs[class.0 as usize]
            .fields
            .iter()
            .map(|f| (f.init, f.ty))
            .collect();
        for (index, (init, ty)) in fields.into_iter().enumerate() {
            let value = match init {
                Some(init) => self.value(init),
                None if self.has_default(ty) => self.default_of(ty),
                None => continue,
            };
            self.fb.emit(Inst::PutField {
                object: this,
                class: ir_class,
                field: base + index as u32,
                src: value,
            });
        }
    }

    /// Specification §4.6: primitives and structs of them have default values.
    fn has_default(&self, ty: Ty) -> bool {
        match self.types.kind(ty) {
            TyKind::Primitive(_) => true,
            TyKind::Struct { id, .. } => self.checked.defs[*id as usize]
                .fields
                .iter()
                .all(|f| f.init.is_some() || self.has_default(f.ty)),
            _ => false,
        }
    }

    fn bind_this(&mut self, sema: Option<lynx_sema::LocalId>, slot: LocalId) {
        self.this = Some(slot);
        if let Some(sema) = sema {
            self.locals.insert(sema, slot);
        }
    }

    /// A type's default value (Specification §4.6). For structs, each field's initializer or
    /// default. Enums have none; constructors use ordinal 0 as a placeholder that the type
    /// checker guarantees is overwritten before it is read.
    fn default_of(&mut self, ty: Ty) -> LocalId {
        let ir = self.ir_type(ty).expect("supported type");
        if matches!(self.types.kind(ty), TyKind::Nullable(_)) {
            let dst = self.temp(ir);
            self.fb.emit(Inst::Null { dst });
            return dst;
        }
        match ir {
            Type::Struct(id) => {
                // Initializers are written in the struct's own type parameters.
                let (def, args) = self.struct_defs[id.0 as usize].clone();
                let map: Vec<(u32, Ty)> = self.checked.defs[def.0 as usize]
                    .type_params
                    .iter()
                    .copied()
                    .zip(args)
                    .collect();
                let saved = std::mem::replace(&mut self.subst, map);
                let fields: Vec<(Option<ExprId>, Ty)> = self.checked.defs[def.0 as usize]
                    .fields
                    .iter()
                    .map(|f| (f.init, f.ty))
                    .collect();
                let values = fields
                    .into_iter()
                    .map(|(init, ty)| match init {
                        Some(init) => self.value(init),
                        None => self.default_of(ty),
                    })
                    .collect();
                self.subst = saved;
                let dst = self.temp(ir);
                self.fb.emit(Inst::Struct {
                    dst,
                    fields: values,
                });
                dst
            }
            Type::Bool => self.constant(ir, Const::Bool(false)),
            Type::F32 | Type::F64 => self.constant(ir, Const::Float(0.0)),
            Type::Char => self.constant(ir, Const::Char('\0')),
            Type::Str => self.constant(ir, Const::Str(String::new())),
            Type::Void | Type::Object => unreachable!("no default value"),
            _ => self.constant(ir, Const::Int(0)),
        }
    }

    fn block(&mut self, block: &ast::Block) {
        for &stmt in &block.stmts {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, id: StmtId) {
        let saved = self.fb.span.replace(self.ast[id].span);
        self.stmt_kind(id);
        self.fb.span = saved;
    }

    fn stmt_kind(&mut self, id: StmtId) {
        let ast = self.ast;
        match &ast[id].kind {
            StmtKind::Block(block) => self.block(block),
            StmtKind::Var(decl) => self.local_var(decl),
            StmtKind::If {
                cond,
                then,
                otherwise,
            } => {
                let cond = self.value(*cond);
                let (then_block, else_block, join) =
                    (self.fb.block(), self.fb.block(), self.fb.block());
                self.fb.terminate(Terminator::Branch {
                    cond,
                    then: then_block,
                    otherwise: else_block,
                });
                self.fb.switch_to(then_block);
                self.stmt(*then);
                self.goto(join);
                self.fb.switch_to(else_block);
                if let Some(otherwise) = otherwise {
                    self.stmt(*otherwise);
                }
                self.goto(join);
                self.fb.switch_to(join);
            }
            StmtKind::While { cond, body } => {
                let (head, body_block, exit) = (self.fb.block(), self.fb.block(), self.fb.block());
                self.goto(head);
                self.fb.switch_to(head);
                let cond = self.value(*cond);
                self.fb.terminate(Terminator::Branch {
                    cond,
                    then: body_block,
                    otherwise: exit,
                });
                self.fb.switch_to(body_block);
                self.loops.push((exit, Some(head)));
                self.stmt(*body);
                self.loops.pop();
                self.goto(head);
                self.fb.switch_to(exit);
            }
            StmtKind::DoWhile { body, cond } => {
                let (body_block, cond_block, exit) =
                    (self.fb.block(), self.fb.block(), self.fb.block());
                self.goto(body_block);
                self.fb.switch_to(body_block);
                self.loops.push((exit, Some(cond_block)));
                self.stmt(*body);
                self.loops.pop();
                self.goto(cond_block);
                self.fb.switch_to(cond_block);
                let cond = self.value(*cond);
                self.fb.terminate(Terminator::Branch {
                    cond,
                    then: body_block,
                    otherwise: exit,
                });
                self.fb.switch_to(exit);
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                match init {
                    ast::ForInit::None => {}
                    ast::ForInit::Var(decl) => self.local_var(decl),
                    ast::ForInit::Exprs(exprs) => {
                        for &expr in exprs {
                            self.expr(expr);
                        }
                    }
                }
                let (head, body_block, step, exit) = (
                    self.fb.block(),
                    self.fb.block(),
                    self.fb.block(),
                    self.fb.block(),
                );
                self.goto(head);
                self.fb.switch_to(head);
                match cond {
                    Some(cond) => {
                        let cond = self.value(*cond);
                        self.fb.terminate(Terminator::Branch {
                            cond,
                            then: body_block,
                            otherwise: exit,
                        });
                    }
                    None => self.goto(body_block),
                }
                self.fb.switch_to(body_block);
                self.loops.push((exit, Some(step)));
                self.stmt(*body);
                self.loops.pop();
                self.goto(step);
                self.fb.switch_to(step);
                for &expr in update {
                    self.expr(expr);
                }
                self.goto(head);
                self.fb.switch_to(exit);
            }
            StmtKind::Return(value) => {
                let value = match value {
                    Some(v) => Some(self.value(*v)),
                    None if self.constructor => self.this,
                    None => None,
                };
                self.leave_tries(0);
                if !self.fb.is_terminated() {
                    self.fb.terminate(Terminator::Return(value));
                }
            }
            StmtKind::Break => {
                let target = self.loops.len() - 1;
                let (exit, _) = self.loops[target];
                self.leave_tries_to_loop(target);
                self.goto(exit);
            }
            StmtKind::Continue => {
                let (target, next) = self
                    .loops
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(i, &(_, next))| next.map(|n| (i, n)))
                    .expect("checked: inside a loop");
                self.leave_tries_to_loop(target);
                self.goto(next);
            }
            StmtKind::Throw(value) => {
                let value = self.value(*value);
                self.fb.terminate(Terminator::Throw(value));
            }
            StmtKind::Try(attempt) => self.try_statement(attempt),
            StmtKind::Switch(switch) => {
                self.switch(switch, None);
            }
            StmtKind::ForEach {
                name,
                iterable,
                body,
                ..
            } => {
                let array = self.value(*iterable);
                let sema_local = self.local_by_span[&at(name.span)];
                let ty = self
                    .ir_type(self.checked.locals[sema_local.0 as usize].ty)
                    .expect("checked loop variable");
                self.declare(sema_local, ty, Some(name.name.clone()));
                if !matches!(self.fb.locals[array.0 as usize].ty, Type::Array(_)) {
                    self.for_each_iterable(*iterable, array, sema_local, ty, *body);
                    return;
                }
                let len = self.temp(Type::I32);
                self.fb.emit(Inst::ArrayLength { dst: len, array });
                let index = self.constant(Type::I32, Const::Int(0));
                let (head, block, step, exit) = (
                    self.fb.block(),
                    self.fb.block(),
                    self.fb.block(),
                    self.fb.block(),
                );
                self.goto(head);
                self.fb.switch_to(head);
                let more = self.temp(Type::Bool);
                self.fb.emit(Inst::Binary {
                    dst: more,
                    op: BinOp::Lt,
                    lhs: index,
                    rhs: len,
                    overflow: Overflow::Wrap,
                });
                self.fb.terminate(Terminator::Branch {
                    cond: more,
                    then: block,
                    otherwise: exit,
                });
                self.fb.switch_to(block);
                let Type::Array(id) = self.fb.locals[array.0 as usize].ty else {
                    unreachable!("checked: an array")
                };
                let element = self.temp(self.program.element(id));
                self.fb.emit(Inst::ArrayGet {
                    dst: element,
                    array,
                    index,
                });
                let element = self.convert(element, ty);
                self.init_local(sema_local, Some(element));
                self.loops.push((exit, Some(step)));
                self.stmt(*body);
                self.loops.pop();
                self.goto(step);
                self.fb.switch_to(step);
                let one = self.constant(Type::I32, Const::Int(1));
                self.fb.emit(Inst::Binary {
                    dst: index,
                    op: BinOp::Add,
                    lhs: index,
                    rhs: one,
                    overflow: Overflow::Wrap,
                });
                self.goto(head);
                self.fb.switch_to(exit);
            }
            StmtKind::Expr(expr) => {
                self.expr(*expr);
            }
            StmtKind::Empty => {}
            StmtKind::Error => {
                unreachable!("rejected by the type checker")
            }
        }
    }

    /// `for (T x : iterable)` over an `Iterable<T>`: `iterator()`, then `hasNext()` and
    /// `next()` until it is done (Specification §16.2).
    fn for_each_iterable(
        &mut self,
        expr: ExprId,
        iterable: LocalId,
        variable: lynx_sema::LocalId,
        ty: Type,
        body: StmtId,
    ) {
        let core_method = |lowerer: &Self, interface: &str, name: &str| {
            let def = lowerer
                .checked
                .defs
                .iter()
                .position(|d| d.name == interface && Some(d.span.file) == lowerer.core)
                .expect("lynx:core declares the iteration interfaces");
            lowerer.checked.defs[def].methods[name][0]
        };
        let (iterator_fn, has_next_fn, next_fn) = (
            core_method(self, "Iterable", "iterator"),
            core_method(self, "Iterator", "hasNext"),
            core_method(self, "Iterator", "next"),
        );
        let iterable_ty = self.checked.expr_types[&expr];
        let iterable_ty = self.concrete(iterable_ty);
        let iterable_ty = match self.types.kind(iterable_ty) {
            TyKind::Nullable(inner) => *inner,
            _ => iterable_ty,
        };
        let iterator = self
            .call_method(iterable, iterable_ty, iterator_fn, Vec::new())
            .expect("iterator() returns an Iterator");
        // The iterator is an object: `Iterator<T>` is an interface.
        let iterator_def = self.checked.functions[iterator_fn.0 as usize].ret;
        let iterator_ty = {
            let iterable_def = self.checked.functions[iterator_fn.0 as usize]
                .owner
                .expect("an interface method");
            let instance = self.instance_of(iterable_ty, iterable_def);
            let map = match instance {
                Some(instance) => self.def_map(iterable_def, instance),
                None => Vec::new(),
            };
            self.subst_with(iterator_def, &map)
        };
        let (head, block, exit) = (self.fb.block(), self.fb.block(), self.fb.block());
        self.goto(head);
        self.fb.switch_to(head);
        let more = self
            .call_method(iterator, iterator_ty, has_next_fn, Vec::new())
            .expect("hasNext() returns a boolean");
        self.fb.terminate(Terminator::Branch {
            cond: more,
            then: block,
            otherwise: exit,
        });
        self.fb.switch_to(block);
        let element = self
            .call_method(iterator, iterator_ty, next_fn, Vec::new())
            .expect("next() returns the element");
        let element = self.convert(element, ty);
        self.init_local(variable, Some(element));
        self.loops.push((exit, Some(head)));
        self.stmt(body);
        self.loops.pop();
        self.goto(head);
        self.fb.switch_to(exit);
    }

    /// Calls interface method `method` on `receiver`, a value of the concrete type
    /// `receiver_ty`: through the method table for objects, directly for structs.
    /// For a class it is a virtual call that names the class's own method, which the
    /// optimizer can often make direct.
    fn call_method(
        &mut self,
        receiver: LocalId,
        receiver_ty: Ty,
        method: FnId,
        args: Vec<LocalId>,
    ) -> Option<LocalId> {
        let sig = &self.checked.functions[method.0 as usize];
        let (owner, slot) = (sig.owner.expect("a method"), sig.slot);
        let owner_args = self.owner_args(receiver_ty, owner);
        let instance = self.func(method, owner_args);
        let ret = self.program.functions[instance.0 as usize].ret;
        let dst = (ret != Type::Void).then(|| self.temp(ret));
        let mut operands = vec![receiver];
        operands.extend(args);
        if let TyKind::Struct { id, .. } = self.types.kind(receiver_ty).clone() {
            let implementation = self.checked.defs[id as usize]
                .itables
                .iter()
                .find(|(interface, _)| *interface == owner)
                .and_then(|(_, slots)| slots[slot? as usize])
                .expect("checked: the struct implements the interface");
            let func = self.method_for(receiver_ty, implementation)?;
            self.fb.emit(Inst::Call {
                dst,
                func,
                args: operands,
            });
        } else if let Some((func, slot)) = self.class_method(receiver_ty, owner, slot, ret) {
            self.fb.emit(Inst::CallVirtual {
                dst,
                slot,
                args: operands,
                method: Some(func),
            });
        } else {
            let interface = self.ir_interface(owner);
            self.fb.emit(Inst::CallInterface {
                dst,
                interface,
                slot: slot.expect("interface methods have slots"),
                args: operands,
            });
        }
        dst
    }

    /// The method, and its slot in the method table, with which class `ty` implements a
    /// method of `interface`. `None` when `ty` is no class, or has only the interface's own
    /// default or an abstract method.
    fn class_method(
        &mut self,
        ty: Ty,
        interface: DefId,
        slot: Option<u32>,
        ret: Type,
    ) -> Option<(FuncId, u32)> {
        let TyKind::Class { id, .. } = self.types.kind(ty).clone() else {
            return None;
        };
        let implementation = self.checked.defs[id as usize]
            .itables
            .iter()
            .find(|(i, _)| *i == interface)
            .and_then(|(_, slots)| slots[slot? as usize])?;
        let sig = &self.checked.functions[implementation.0 as usize];
        let (owner, slot) = (sig.owner?, sig.slot?);
        if self.checked.defs[owner.0 as usize].kind != DefKind::Class {
            return None;
        }
        let func = self.method_for(ty, implementation)?;
        (self.program.functions[func.0 as usize].ret == ret).then_some((func, slot))
    }

    /// Jumps to `target` unless the current block already ended (after `return` or `break`).
    fn goto(&mut self, target: BlockId) {
        if !self.fb.is_terminated() {
            self.fb.terminate(Terminator::Goto(target));
        }
    }

    fn local_var(&mut self, decl: &ast::VarDecl) {
        let sema_local = self.local_by_span[&at(decl.name.span)];
        let ty = self.checked.locals[sema_local.0 as usize].ty;
        let ty = self.ir_type(ty).expect("checked local types are supported");
        self.declare(sema_local, ty, Some(decl.name.name.clone()));
        let value = decl.init.map(|init| self.value(init));
        self.init_local(sema_local, value);
    }

    /// Whether a variable lives in a heap cell: a closure captures it, and it is assigned
    /// after its declaration, so the closure and the function must share it.
    fn is_cell(&self, local: lynx_sema::LocalId) -> bool {
        self.checked.captured.contains(&local) && self.checked.mutated.contains(&local)
    }

    /// The class of cells holding a `ty`.
    fn cell_class(&mut self, ty: Type) -> ClassId {
        if let Some(&class) = self.cell_classes.get(&ty) {
            return class;
        }
        let object = self.object_class();
        let vtable = self.program.classes[object.0 as usize].vtable.clone();
        self.program.classes.push(ClassDef {
            name: "cell".to_string(),
            parent: Some(object),
            fields: vec![FieldDef {
                name: "value".to_string(),
                ty,
            }],
            vtable,
            itables: Vec::new(),
            is_abstract: false,
        });
        let class = ClassId(self.program.classes.len() as u32 - 1);
        self.cell_classes.insert(ty, class);
        class
    }

    /// Makes the slot of a Lynx variable: a cell object for shared variables.
    fn declare(&mut self, local: lynx_sema::LocalId, ty: Type, name: Option<String>) -> LocalId {
        if self.is_cell(local) {
            let cell = self.cell_class(ty);
            self.cells.insert(local, cell);
            let slot = self.fb.local(Type::Object, name);
            self.locals.insert(local, slot);
            return slot;
        }
        let slot = self.fb.local(ty, name);
        self.locals.insert(local, slot);
        slot
    }

    /// Where a variable's declaration runs: a shared variable gets a new cell each time, so
    /// closures made in different loop iterations see different variables.
    fn init_local(&mut self, local: lynx_sema::LocalId, value: Option<LocalId>) {
        let slot = self.locals[&local];
        if let Some(&class) = self.cells.get(&local) {
            self.fb.emit(Inst::New { dst: slot, class });
            if let Some(value) = value {
                self.fb.emit(Inst::PutField {
                    object: slot,
                    class,
                    field: 0,
                    src: value,
                });
            }
        } else if let Some(value) = value {
            self.fb.emit(Inst::Copy {
                dst: slot,
                src: value,
            });
        }
    }

    /// A new lambda or anonymous class object, holding what it captures.
    fn closure(&mut self, id: ExprId) -> LocalId {
        let def = self.checked.closures[&id];
        // The closure's class is generic over the type parameters of the code around it.
        let class_ty = self.this_type(def);
        let class = self.class_for(class_ty);
        let args: Vec<LocalId> = match &self.ast[id].kind {
            ExprKind::New { args, .. } => args.iter().map(|&arg| self.value(arg)).collect(),
            _ => Vec::new(),
        };
        let dst = self.temp(Type::Object);
        self.fb.emit(Inst::New { dst, class });
        let inherited = self.inherited_fields(def);
        let own = self.checked.defs[def.0 as usize].fields.len() as u32;
        let captures = self.checked.defs[def.0 as usize].captures.clone();
        // Captures first: the superclass constructor may call methods that use them.
        for (i, local) in captures.into_iter().enumerate() {
            let src = self.locals[&local];
            self.fb.emit(Inst::PutField {
                object: dst,
                class,
                field: inherited + own + i as u32,
                src,
            });
        }
        if let Some(&Resolution::Function(constructor)) = self.checked.resolutions.get(&id) {
            let mut operands = vec![dst];
            operands.extend(args);
            self.fb.emit(Inst::Call {
                dst: None,
                func: FuncId(constructor.0),
                args: operands,
            });
        }
        let fields: Vec<(Option<ExprId>, Ty)> = self.checked.defs[def.0 as usize]
            .fields
            .iter()
            .map(|f| (f.init, f.ty))
            .collect();
        for (index, (init, ty)) in fields.into_iter().enumerate() {
            let value = match init {
                Some(init) => self.value(init),
                None if self.has_default(ty) => self.default_of(ty),
                None => continue,
            };
            self.fb.emit(Inst::PutField {
                object: dst,
                class,
                field: inherited + index as u32,
                src: value,
            });
        }
        dst
    }

    fn temp(&mut self, ty: Type) -> LocalId {
        self.fb.local(ty, None)
    }

    fn constant(&mut self, ty: Type, value: Const) -> LocalId {
        let dst = self.temp(ty);
        self.fb.emit(Inst::Const { dst, value });
        dst
    }

    /// Lowers an expression that produces a value, applying its implicit conversion.
    fn value(&mut self, id: ExprId) -> LocalId {
        match self.expr(id) {
            Some(value) => value,
            // A call of generic code left out after E0143 has no value; the program is not
            // built, so any value of the right type lets lowering go on.
            None if !self.diagnostics.is_empty() => {
                let ty = self.expr_type(id);
                self.temp(ty)
            }
            None => panic!("expression has a value"),
        }
    }

    /// Lowers an expression; applies the implicit conversion the type checker recorded.
    /// Returns `None` for `void` calls.
    fn expr(&mut self, id: ExprId) -> Option<LocalId> {
        let value = self.expr_raw(id)?;
        match self.checked.coercions.get(&id) {
            Some(&target) => {
                let target = self
                    .ir_type(target)
                    .expect("coercions target supported types");
                Some(self.convert(value, target))
            }
            None => Some(value),
        }
    }

    fn convert(&mut self, value: LocalId, to: Type) -> LocalId {
        let from = self.fb.locals[value.0 as usize].ty;
        if from == to {
            return value;
        }
        if let Type::Option(option) = to {
            let value_ty = self.program.option_value(option);
            if let Type::Option(_) = from {
                // `S?` to `T?`: null stays null, a value converts.
                return self.map_present(value, to, |lowerer, present| {
                    let converted = lowerer.convert(present, value_ty);
                    let dst = lowerer.temp(to);
                    lowerer.fb.emit(Inst::Wrap {
                        dst,
                        src: converted,
                    });
                    dst
                });
            }
            let converted = self.convert(value, value_ty);
            let dst = self.temp(to);
            self.fb.emit(Inst::Wrap {
                dst,
                src: converted,
            });
            return dst;
        }
        if let (Type::Struct(id), Type::Object) = (from, to) {
            // A struct converted to an interface is copied into a box object (§12.2).
            let class = self.box_class(id);
            let dst = self.temp(Type::Object);
            self.fb.emit(Inst::New { dst, class });
            self.fb.emit(Inst::PutField {
                object: dst,
                class,
                field: 0,
                src: value,
            });
            return dst;
        }
        let dst = self.temp(to);
        self.fb.emit(Inst::Convert { dst, src: value });
        dst
    }

    /// A value's `toString()` text. Structs use their declared `toString()` or the
    /// generated one; enums use their constant's name.
    fn stringify(&mut self, value: LocalId) -> LocalId {
        // Values that may be null print as "null" then.
        if matches!(
            self.fb.locals[value.0 as usize].ty,
            Type::Option(_) | Type::Object | Type::Array(_)
        ) {
            let text = self.temp(Type::Str);
            let is_null = self.temp(Type::Bool);
            self.fb.emit(Inst::IsNull {
                dst: is_null,
                src: value,
            });
            let (null, present, join) = (self.fb.block(), self.fb.block(), self.fb.block());
            self.fb.terminate(Terminator::Branch {
                cond: is_null,
                then: null,
                otherwise: present,
            });
            self.fb.switch_to(null);
            let word = self.string("null");
            self.fb.emit(Inst::Copy {
                dst: text,
                src: word,
            });
            self.goto(join);
            self.fb.switch_to(present);
            let present_value = self.unwrap(value);
            let shown = self.stringify_present(present_value);
            self.fb.emit(Inst::Copy {
                dst: text,
                src: shown,
            });
            self.goto(join);
            self.fb.switch_to(join);
            return text;
        }
        self.stringify_present(value)
    }

    /// The value inside an option, or an object or array as non-null; the caller knows it is
    /// not null.
    fn unwrap(&mut self, value: LocalId) -> LocalId {
        match self.fb.locals[value.0 as usize].ty {
            Type::Option(id) => {
                let dst = self.temp(self.program.option_value(id));
                self.fb.emit(Inst::Unwrap { dst, src: value });
                dst
            }
            _ => value,
        }
    }

    /// `result` is null when `value` is, and otherwise `present(unwrapped value)`.
    fn map_present(
        &mut self,
        value: LocalId,
        result_ty: Type,
        present: impl FnOnce(&mut Self, LocalId) -> LocalId,
    ) -> LocalId {
        let result = self.temp(result_ty);
        let is_null = self.temp(Type::Bool);
        self.fb.emit(Inst::IsNull {
            dst: is_null,
            src: value,
        });
        let (null, some, join) = (self.fb.block(), self.fb.block(), self.fb.block());
        self.fb.terminate(Terminator::Branch {
            cond: is_null,
            then: null,
            otherwise: some,
        });
        self.fb.switch_to(null);
        self.fb.emit(Inst::Null { dst: result });
        self.goto(join);
        self.fb.switch_to(some);
        let inner = self.unwrap(value);
        let mapped = present(self, inner);
        self.fb.emit(Inst::Copy {
            dst: result,
            src: mapped,
        });
        self.goto(join);
        self.fb.switch_to(join);
        result
    }

    fn stringify_present(&mut self, value: LocalId) -> LocalId {
        let func = match self.fb.locals[value.0 as usize].ty {
            Type::Str => return value,
            Type::Object => {
                // Slot 0 is `Object.toString()`, which every class inherits or overrides.
                let dst = self.temp(Type::Str);
                self.fb.emit(Inst::CallVirtual {
                    dst: Some(dst),
                    slot: 0,
                    args: vec![value],
                    method: None,
                });
                return dst;
            }
            Type::Struct(id) => {
                let (def, args) = self.struct_defs[id.0 as usize].clone();
                match self.checked.defs[def.0 as usize].to_string {
                    Some(declared) => self.func(declared, args),
                    None => self.generated(Generated::StructToString(id)),
                }
            }
            Type::Enum(id) => self.generated(Generated::EnumName(id)),
            Type::Array(id) => self.generated(Generated::ArrayToString(id)),
            _ => {
                let dst = self.temp(Type::Str);
                self.fb.emit(Inst::ToString { dst, src: value });
                return dst;
            }
        };
        let dst = self.temp(Type::Str);
        self.fb.emit(Inst::Call {
            dst: Some(dst),
            func,
            args: vec![value],
        });
        dst
    }

    fn expr_raw(&mut self, id: ExprId) -> Option<LocalId> {
        let ast = self.ast;
        Some(match &ast[id].kind {
            ExprKind::Literal(Literal::Null) => {
                // `null` takes the nullable type it converts to.
                let target = self.checked.coercions[&id];
                let ty = self.ir_type(target).expect("nullable type");
                let dst = self.temp(ty);
                self.fb.emit(Inst::Null { dst });
                dst
            }
            ExprKind::Name { .. } => {
                // A narrowed local reads as its non-null type (Specification §7.3).
                let value = self.read(id);
                if matches!(self.fb.locals[value.0 as usize].ty, Type::Option(_))
                    && !matches!(self.expr_type(id), Type::Option(_))
                {
                    self.unwrap(value)
                } else {
                    value
                }
            }
            ExprKind::Postfix {
                op: ast::PostfixOp::NonNull,
                operand,
            } => {
                let value = self.value(*operand);
                if matches!(
                    self.fb.locals[value.0 as usize].ty,
                    Type::Option(_) | Type::Object | Type::Array(_)
                ) {
                    self.fb.emit(Inst::CheckNull { src: value });
                }
                self.unwrap(value)
            }
            ExprKind::Member {
                object,
                null_safe: true,
                ..
            } => {
                let object = *object;
                return self.null_safe(id, object, |lowerer| Some(lowerer.read(id)));
            }
            ExprKind::Call { callee, args }
                if matches!(
                    &ast[*callee].kind,
                    ExprKind::Member {
                        null_safe: true,
                        ..
                    }
                ) =>
            {
                let ExprKind::Member { object, .. } = &ast[*callee].kind else {
                    unreachable!("matched above")
                };
                let (object, callee) = (*object, *callee);
                return self.null_safe(id, object, |lowerer| lowerer.call(id, callee, args));
            }
            ExprKind::Literal(literal) => {
                let ty = self.expr_type(id);
                let value = match literal {
                    Literal::Int { value, .. } if ty.is_float() => Const::Float(*value as f64),
                    Literal::Int { value, .. } => Const::Int(*value as i128),
                    Literal::Float { text, .. } if ty == Type::F32 => Const::Float(f64::from(
                        text.parse::<f32>().expect("checked float literal"),
                    )),
                    Literal::Float { text, .. } => {
                        Const::Float(text.parse().expect("checked float literal"))
                    }
                    Literal::Char(c) => Const::Char(*c),
                    Literal::String(s) => Const::Str(s.clone()),
                    Literal::Bool(b) => Const::Bool(*b),
                    Literal::Null => unreachable!("rejected by the type checker"),
                };
                self.constant(ty, value)
            }
            ExprKind::Unary { op, operand } => self.unary(*op, *operand, id)?,
            ExprKind::Postfix { op, operand } => {
                let place = self.place(*operand);
                let old = self.read_place(&place);
                let ty = self.fb.locals[old.0 as usize].ty;
                let one = self.constant(ty, Const::Int(1));
                let new = self.temp(ty);
                let bin = if *op == ast::PostfixOp::Increment {
                    BinOp::Add
                } else {
                    BinOp::Sub
                };
                self.fb.emit(Inst::Binary {
                    dst: new,
                    op: bin,
                    lhs: old,
                    rhs: one,
                    overflow: self.overflow(),
                });
                self.write_place(&place, new);
                old
            }
            ExprKind::Binary { op, lhs, rhs } => self.binary(id, *op, *lhs, *rhs),
            ExprKind::Assign { op, target, value } => self.assign(*op, *target, *value),
            ExprKind::Conditional {
                cond,
                then,
                otherwise,
            } => {
                let ty = self.expr_type(id);
                let result = self.temp(ty);
                let cond = self.value(*cond);
                let (then_block, else_block, join) =
                    (self.fb.block(), self.fb.block(), self.fb.block());
                self.fb.terminate(Terminator::Branch {
                    cond,
                    then: then_block,
                    otherwise: else_block,
                });
                for (block, branch) in [(then_block, *then), (else_block, *otherwise)] {
                    self.fb.switch_to(block);
                    let value = self.value(branch);
                    self.fb.emit(Inst::Copy {
                        dst: result,
                        src: value,
                    });
                    self.goto(join);
                }
                self.fb.switch_to(join);
                result
            }
            ExprKind::As { expr, .. } => {
                let value = self.value(*expr);
                let to = self.expr_type(id);
                if matches!(self.fb.locals[value.0 as usize].ty, Type::Object) {
                    // A checked downcast; a struct target is unboxed.
                    let (test, boxed) = self.type_test(self.checked.expr_types[&id]);
                    self.fb.emit(Inst::CheckCast {
                        object: value,
                        test,
                    });
                    match boxed {
                        Some(s) => self.unbox(value, s),
                        None => value,
                    }
                } else {
                    self.convert(value, to)
                }
            }
            ExprKind::Call { callee, args } => return self.call(id, *callee, args),
            // `super` as a receiver is `this`, seen as its superclass.
            ExprKind::This | ExprKind::Super => self.read(id),
            ExprKind::Index { object, index } => {
                let array = self.value(*object);
                let index = self.value(*index);
                let dst_ty = self.expr_type(id);
                let dst = self.temp(dst_ty);
                self.fb.emit(Inst::ArrayGet { dst, array, index });
                dst
            }
            ExprKind::Array(elements) => {
                let values: Vec<LocalId> = elements.iter().map(|&e| self.value(e)).collect();
                let ty = self.expr_type(id);
                self.array_of(ty, values)
            }
            ExprKind::NewArray { len, .. } => {
                let len = self.value(*len);
                let ty = self.expr_type(id);
                let dst = self.temp(ty);
                let element = self.checked.expr_types[&id];
                let element = match self.types.kind(element) {
                    TyKind::Array(e) => *e,
                    _ => unreachable!("checked: an array"),
                };
                // Only the library makes arrays of a type parameter, and it sets each
                // element before it reads it.
                let unset = matches!(self.types.kind(element), TyKind::Param { .. });
                self.fb.emit(Inst::NewArray { dst, len, unset });
                // Zero is the default of numbers, booleans, and characters; strings and
                // structs get theirs stored.
                let Type::Array(array_id) = ty else {
                    unreachable!("an array type")
                };
                if !unset && matches!(self.program.element(array_id), Type::Str | Type::Struct(_)) {
                    let fill = self.default_of(element);
                    self.for_each_index(dst, |lowerer, index| {
                        lowerer.fb.emit(Inst::ArraySet {
                            array: dst,
                            index,
                            src: fill,
                        });
                    });
                }
                dst
            }
            ExprKind::Is { expr, ty, binding } => {
                let object = self.value(*expr);
                let target = self.checked.resolved_types[ty];
                if !matches!(
                    self.fb.locals[object.0 as usize].ty,
                    Type::Option(_) | Type::Object
                ) {
                    // A value that is never null, tested for its own type: always true.
                    if let Some(binding) = binding {
                        self.bind_pattern(binding, target, object, None);
                    }
                    return Some(self.constant(Type::Bool, Const::Bool(true)));
                }
                if let Type::Option(_) = self.fb.locals[object.0 as usize].ty {
                    // `x is T` on a `T?` tests for null.
                    let is_null = self.temp(Type::Bool);
                    self.fb.emit(Inst::IsNull {
                        dst: is_null,
                        src: object,
                    });
                    let dst = self.temp(Type::Bool);
                    self.fb.emit(Inst::Unary {
                        dst,
                        op: UnOp::Not,
                        src: is_null,
                        overflow: Overflow::Wrap,
                    });
                    if let Some(binding) = binding {
                        let (bind, join) = (self.fb.block(), self.fb.block());
                        self.fb.terminate(Terminator::Branch {
                            cond: dst,
                            then: bind,
                            otherwise: join,
                        });
                        self.fb.switch_to(bind);
                        let value = self.unwrap(object);
                        let target_ty = self.ir_type(target).expect("checked pattern type");
                        let value = self.convert(value, target_ty);
                        let sema_local = self.local_by_span[&at(binding.span)];
                        let slot = *self.locals.entry(sema_local).or_insert_with(|| {
                            self.fb.local(target_ty, Some(binding.name.clone()))
                        });
                        self.fb.emit(Inst::Copy {
                            dst: slot,
                            src: value,
                        });
                        self.goto(join);
                        self.fb.switch_to(join);
                    }
                    return Some(dst);
                }
                let (test, boxed) = self.type_test(target);
                let dst = self.temp(Type::Bool);
                self.fb.emit(Inst::InstanceOf { dst, object, test });
                if let Some(binding) = binding {
                    // The variable gets the value only when the test succeeds.
                    let (bind, join) = (self.fb.block(), self.fb.block());
                    self.fb.terminate(Terminator::Branch {
                        cond: dst,
                        then: bind,
                        otherwise: join,
                    });
                    self.fb.switch_to(bind);
                    self.bind_pattern(binding, target, object, boxed);
                    self.goto(join);
                    self.fb.switch_to(join);
                }
                dst
            }
            ExprKind::Member { .. } => self.read(id),
            ExprKind::Struct { fields, .. } => self.struct_literal(id, fields),
            ExprKind::Lambda { .. } | ExprKind::New { body: Some(_), .. } => self.closure(id),
            ExprKind::New { args, .. } => {
                let Resolution::Function(constructor) = self.checked.resolutions[&id] else {
                    unreachable!("checked: `new` calls a constructor")
                };
                let mut operands: Vec<LocalId> = args.iter().map(|&arg| self.value(arg)).collect();
                let owner = self.checked.functions[constructor.0 as usize]
                    .owner
                    .expect("constructors have an owner");
                let dst_ty = self.expr_type(id);
                let dst = self.temp(dst_ty);
                let type_args = self.recorded_args(id);
                let func = self.func(constructor, type_args);
                if self.is_class(owner) {
                    let instance = self.checked.expr_types[&id];
                    let instance = self.concrete(instance);
                    let class = self.class_for(instance);
                    self.fb.emit(Inst::New { dst, class });
                    operands.insert(0, dst);
                    self.fb.emit(Inst::Call {
                        dst: None,
                        func,
                        args: operands,
                    });
                } else {
                    self.fb.emit(Inst::Call {
                        dst: Some(dst),
                        func,
                        args: operands,
                    });
                }
                dst
            }
            ExprKind::Switch(switch) => {
                let result_ty = self.expr_type(id);
                let result = self.temp(result_ty);
                self.switch(switch, Some(result));
                result
            }
            _ => unreachable!("rejected by the type checker"),
        })
    }

    fn struct_literal(&mut self, id: ExprId, fields: &[(ast::Ident, ExprId)]) -> LocalId {
        let ty = self.expr_type(id);
        let Type::Struct(s) = ty else {
            unreachable!("checked: struct literal")
        };
        let (def, args) = self.struct_defs[s.0 as usize].clone();
        let info = &self.checked.defs[def.0 as usize];
        let mut values: Vec<Option<LocalId>> = vec![None; info.fields.len()];
        // Given fields run in source order; the rest take their defaults.
        for (name, value) in fields {
            let index = info.field(&name.name).expect("checked field") as usize;
            values[index] = Some(self.value(*value));
        }
        let missing: Vec<(usize, Option<ExprId>, Ty)> = info
            .fields
            .iter()
            .enumerate()
            .filter(|(i, _)| values[*i].is_none())
            .map(|(i, f)| (i, f.init, f.ty))
            .collect();
        // Initializers are written in the struct's own type parameters.
        let map: Vec<(u32, Ty)> = info.type_params.iter().copied().zip(args).collect();
        let saved = std::mem::replace(&mut self.subst, map);
        for (index, init, field_ty) in missing {
            values[index] = Some(match init {
                Some(init) => self.value(init),
                None => self.default_of(field_ty),
            });
        }
        self.subst = saved;
        let dst = self.temp(ty);
        self.fb.emit(Inst::Struct {
            dst,
            fields: values
                .into_iter()
                .map(|v| v.expect("every field"))
                .collect(),
        });
        dst
    }

    /// A switch statement, or a switch expression storing its value in `result`. Cases are
    /// compared in order; `default` runs when none matches, wherever it is written.
    fn switch(&mut self, switch: &ast::Switch, result: Option<LocalId>) {
        let mut scrutinee = self.value(switch.scrutinee);
        let exit = self.fb.block();
        let is_null_pattern = |p: &ast::Pattern| matches!(p, ast::Pattern::Literal(e) if matches!(self.ast[*e].kind, ExprKind::Literal(Literal::Null)));
        let bodies: Vec<BlockId> = switch.arms.iter().map(|_| self.fb.block()).collect();
        let nullable = matches!(
            self.checked
                .types
                .kind(self.checked.expr_types[&switch.scrutinee]),
            TyKind::Nullable(_)
        );
        if nullable {
            // Null goes to `case null`, or throws `NullException` (Specification §16.5).
            let is_null = self.temp(Type::Bool);
            self.fb.emit(Inst::IsNull {
                dst: is_null,
                src: scrutinee,
            });
            let (null, present) = (self.fb.block(), self.fb.block());
            self.fb.terminate(Terminator::Branch {
                cond: is_null,
                then: null,
                otherwise: present,
            });
            self.fb.switch_to(null);
            match switch
                .arms
                .iter()
                .position(|arm| arm.patterns.iter().any(is_null_pattern))
            {
                Some(arm) => self.goto(bodies[arm]),
                None => {
                    self.fb.emit(Inst::CheckNull { src: scrutinee });
                    self.fb.terminate(Terminator::Unreachable);
                }
            }
            self.fb.switch_to(present);
            scrutinee = self.unwrap(scrutinee);
        }
        let ty = self.fb.locals[scrutinee.0 as usize].ty;
        let mut default = None;
        for (arm_index, arm) in switch.arms.iter().enumerate() {
            if arm.patterns.is_empty() {
                default = Some(arm);
                continue;
            }
            let body = bodies[arm_index];
            let mut binding = None;
            for pattern in &arm.patterns {
                if is_null_pattern(pattern) {
                    continue;
                }
                if let ast::Pattern::Type {
                    ty: target,
                    binding: name,
                } = pattern
                {
                    let target = self.checked.resolved_types[target];
                    let (test, boxed) = self.type_test(target);
                    let matches = self.temp(Type::Bool);
                    self.fb.emit(Inst::InstanceOf {
                        dst: matches,
                        object: scrutinee,
                        test,
                    });
                    binding = Some((name, target, boxed));
                    let next = self.fb.block();
                    self.fb.terminate(Terminator::Branch {
                        cond: matches,
                        then: body,
                        otherwise: next,
                    });
                    self.fb.switch_to(next);
                    continue;
                }
                let value = match pattern {
                    ast::Pattern::Literal(expr) => self.value(*expr),
                    ast::Pattern::Name(name) => {
                        let Type::Enum(e) = ty else {
                            unreachable!("checked: enum constants only in enum switches")
                        };
                        let ordinal = self.checked.enums[e.0 as usize]
                            .constants
                            .iter()
                            .position(|c| *c == name.name)
                            .expect("checked constant");
                        self.constant(ty, Const::Int(ordinal as i128))
                    }
                    ast::Pattern::Type { .. } => unreachable!("rejected by the type checker"),
                };
                let matches = self.temp(Type::Bool);
                self.fb.emit(Inst::Binary {
                    dst: matches,
                    op: BinOp::Eq,
                    lhs: scrutinee,
                    rhs: value,
                    overflow: Overflow::Wrap,
                });
                let next = self.fb.block();
                self.fb.terminate(Terminator::Branch {
                    cond: matches,
                    then: body,
                    otherwise: next,
                });
                self.fb.switch_to(next);
            }
            let no_match = self.fb.current;
            self.fb.switch_to(body);
            if let Some((name, target, boxed)) = binding {
                self.bind_pattern(name, target, scrutinee, boxed);
            }
            self.arm(&arm.body, result, exit);
            self.fb.switch_to(BlockId(no_match as u32));
        }
        match default {
            Some(arm) => self.arm(&arm.body, result, exit),
            // The type checker proved some case matches.
            None if result.is_some() => self.fb.terminate(Terminator::Unreachable),
            None => self.goto(exit),
        }
        self.fb.switch_to(exit);
    }

    fn arm(&mut self, body: &ast::ArmBody, result: Option<LocalId>, exit: BlockId) {
        match (body, result) {
            (ast::ArmBody::Expr(expr), Some(result)) => {
                let value = self.value(*expr);
                self.fb.emit(Inst::Copy {
                    dst: result,
                    src: value,
                });
            }
            (ast::ArmBody::Expr(expr), None) => {
                self.expr(*expr);
            }
            (ast::ArmBody::Throw(value), _) => {
                let value = self.value(*value);
                self.fb.terminate(Terminator::Throw(value));
            }
            (ast::ArmBody::Block(block), None) => {
                // `break` inside a switch statement leaves the switch.
                self.loops.push((exit, None));
                self.block(block);
                self.loops.pop();
            }
            _ => unreachable!("rejected by the type checker"),
        }
        self.goto(exit);
    }

    /// Reads a variable, field, or enum constant into a fresh temporary, so later side
    /// effects in the same expression (`a + (a = 5)`) cannot change a value already read.
    fn read(&mut self, place: ExprId) -> LocalId {
        match self.checked.resolutions[&place] {
            Resolution::Local(local) => {
                let slot = self.locals[&local];
                if let Some(&class) = self.cells.get(&local) {
                    let ty = self.program.classes[class.0 as usize].fields[0].ty;
                    let dst = self.temp(ty);
                    self.fb.emit(Inst::GetField {
                        dst,
                        object: slot,
                        class,
                        field: 0,
                    });
                    return dst;
                }
                let ty = self.fb.locals[slot.0 as usize].ty;
                let dst = self.temp(ty);
                self.fb.emit(Inst::Copy { dst, src: slot });
                dst
            }
            Resolution::Global(global) => {
                let ty = self
                    .ir_type(self.checked.globals[global.0 as usize].ty)
                    .expect("supported global");
                let dst = self.temp(ty);
                self.fb.emit(Inst::LoadGlobal {
                    dst,
                    global: GlobalId(global.0),
                });
                dst
            }
            Resolution::Field(owner, field) => {
                let object = match &self.ast[place].kind {
                    ExprKind::Member { object, .. } => Some(*object),
                    _ => None,
                };
                let src = match object {
                    Some(object) => self.object_value(object),
                    None => self.this.expect("checked: fields by name need `this`"),
                };
                if self.is_class(owner) {
                    let class = self.owner_class(object, owner);
                    let field = self.inherited_fields(owner) + field;
                    let ty = self.program.classes[class.0 as usize].fields[field as usize].ty;
                    let dst = self.temp(ty);
                    self.fb.emit(Inst::GetField {
                        dst,
                        object: src,
                        class,
                        field,
                    });
                    return dst;
                }
                let s = self.owner_struct(object, owner);
                let ty = self.program.structs[s.0 as usize].fields[field as usize].ty;
                let dst = self.temp(ty);
                self.fb.emit(Inst::Field { dst, src, field });
                dst
            }
            Resolution::EnumConstant(e, ordinal) => {
                self.constant(Type::Enum(EnumId(e.0)), Const::Int(ordinal as i128))
            }
            Resolution::Function(_) | Resolution::Intrinsic(_) | Resolution::Method(_) => {
                unreachable!("functions are not values")
            }
        }
    }

    /// Stores `value` into a variable or field.
    fn write(&mut self, place: ExprId, value: LocalId) {
        match self.checked.resolutions[&place] {
            Resolution::Local(local) => {
                let slot = self.locals[&local];
                match self.cells.get(&local) {
                    Some(&class) => self.fb.emit(Inst::PutField {
                        object: slot,
                        class,
                        field: 0,
                        src: value,
                    }),
                    None => self.fb.emit(Inst::Copy {
                        dst: slot,
                        src: value,
                    }),
                }
            }
            Resolution::Global(global) => self.fb.emit(Inst::StoreGlobal {
                global: GlobalId(global.0),
                src: value,
            }),
            // An object's field: the object is a reference, so it changes in place.
            Resolution::Field(owner, field) if self.is_class(owner) => {
                let object_expr = match &self.ast[place].kind {
                    ExprKind::Member { object, .. } => Some(*object),
                    _ => None,
                };
                let object = match object_expr {
                    Some(object) => self.value(object),
                    None => self.this.expect("checked: fields by name need `this`"),
                };
                let class = self.owner_class(object_expr, owner);
                let field = self.inherited_fields(owner) + field;
                self.fb.emit(Inst::PutField {
                    object,
                    class,
                    field,
                    src: value,
                });
            }
            // A field of `this` written by its plain name; `value.field` goes through places.
            Resolution::Field(_, field) => self.fb.emit(Inst::SetField {
                dst: self.this.expect("checked: fields by name need `this`"),
                field,
                src: value,
            }),
            Resolution::EnumConstant(..)
            | Resolution::Function(_)
            | Resolution::Intrinsic(_)
            | Resolution::Method(_) => {
                unreachable!("checked assignment target")
            }
        }
    }

    fn unary(&mut self, op: ast::UnaryOp, operand: ExprId, id: ExprId) -> Option<LocalId> {
        let (ir_op, overflow) = match op {
            ast::UnaryOp::Plus => return Some(self.value(operand)),
            ast::UnaryOp::Neg => {
                // A negative integer literal is one constant (it may not fit without the sign).
                if let ExprKind::Literal(Literal::Int { value, .. }) = &self.ast[operand].kind {
                    let ty = self.expr_type(id);
                    let value = -(*value as i128);
                    let constant = if ty.is_float() {
                        Const::Float(value as f64)
                    } else {
                        Const::Int(value)
                    };
                    return Some(self.constant(ty, constant));
                }
                (UnOp::Neg, self.overflow())
            }
            ast::UnaryOp::Not => (UnOp::Not, Overflow::Wrap),
            ast::UnaryOp::BitNot => (UnOp::BitNot, Overflow::Wrap),
            ast::UnaryOp::PreIncrement | ast::UnaryOp::PreDecrement => {
                let place = self.place(operand);
                let old = self.read_place(&place);
                let ty = self.fb.locals[old.0 as usize].ty;
                let one = self.constant(ty, Const::Int(1));
                let new = self.temp(ty);
                let bin = if op == ast::UnaryOp::PreIncrement {
                    BinOp::Add
                } else {
                    BinOp::Sub
                };
                self.fb.emit(Inst::Binary {
                    dst: new,
                    op: bin,
                    lhs: old,
                    rhs: one,
                    overflow: self.overflow(),
                });
                self.write_place(&place, new);
                return Some(new);
            }
            ast::UnaryOp::Await => {
                // Turned into the state machine's suspension by crate::asyncs.
                let task_ty = self.concrete(self.checked.expr_types[&operand]);
                let task = self.value(operand);
                let value = self.task_value(task_ty);
                let is_done = self.task_method(task_ty, "isDone", 0);
                let result = self.task_method(task_ty, "__result", 0);
                let then = self.task_method(task_ty, "__then", 1);
                // A `Task<void>`'s result is lynx:core's `__Void`, which nothing reads.
                let raw = self.program.functions[result.0 as usize].ret;
                let dst = self.temp(raw);
                self.fb.emit(Inst::Await {
                    dst: Some(dst),
                    task,
                    is_done,
                    result,
                    then,
                });
                // Generic code awaiting a `Task<T>` with `T` = `void` still has a value.
                let _ = value;
                let written_void = self.types.is(self.checked.expr_types[&id], P::Void);
                return (!written_void).then_some(dst);
            }
        };
        let src = self.value(operand);
        let dst_ty = self.expr_type(id);
        let dst = self.temp(dst_ty);
        let overflow = if self.fb.locals[src.0 as usize].ty.is_int() {
            overflow
        } else {
            Overflow::Wrap
        };
        self.fb.emit(Inst::Unary {
            dst,
            op: ir_op,
            src,
            overflow,
        });
        Some(dst)
    }

    fn binary(&mut self, id: ExprId, op: ast::BinaryOp, lhs: ExprId, rhs: ExprId) -> LocalId {
        use ast::BinaryOp as B;
        if op == B::Coalesce {
            // `a ?? b`: the value of `a`, or `b` when it is null; `b` runs only then.
            let left = self.value(lhs);
            if !matches!(
                self.fb.locals[left.0 as usize].ty,
                Type::Option(_) | Type::Object | Type::Array(_)
            ) {
                return left; // never null
            }
            let result_ty = self.expr_type(id);
            let result = self.temp(result_ty);
            let is_null = self.temp(Type::Bool);
            self.fb.emit(Inst::IsNull {
                dst: is_null,
                src: left,
            });
            let (null, some, join) = (self.fb.block(), self.fb.block(), self.fb.block());
            self.fb.terminate(Terminator::Branch {
                cond: is_null,
                then: null,
                otherwise: some,
            });
            self.fb.switch_to(some);
            let present = if result_ty == self.fb.locals[left.0 as usize].ty {
                left
            } else {
                self.unwrap(left)
            };
            self.fb.emit(Inst::Copy {
                dst: result,
                src: present,
            });
            self.goto(join);
            self.fb.switch_to(null);
            let right = self.value(rhs);
            self.fb.emit(Inst::Copy {
                dst: result,
                src: right,
            });
            self.goto(join);
            self.fb.switch_to(join);
            return result;
        }
        let is_null_literal =
            |e: ExprId| matches!(self.ast[e].kind, ExprKind::Literal(Literal::Null));
        if matches!(op, B::Eq | B::NotEq) && (is_null_literal(lhs) || is_null_literal(rhs)) {
            let other = if is_null_literal(lhs) { rhs } else { lhs };
            let value = self.value(other);
            let is_null = if matches!(
                self.fb.locals[value.0 as usize].ty,
                Type::Option(_) | Type::Object | Type::Array(_)
            ) {
                let dst = self.temp(Type::Bool);
                self.fb.emit(Inst::IsNull { dst, src: value });
                dst
            } else {
                // A non-null value is never null.
                self.constant(Type::Bool, Const::Bool(false))
            };
            if op == B::Eq {
                return is_null;
            }
            let dst = self.temp(Type::Bool);
            self.fb.emit(Inst::Unary {
                dst,
                op: UnOp::Not,
                src: is_null,
                overflow: Overflow::Wrap,
            });
            return dst;
        }
        if matches!(op, B::And | B::Or) {
            // Short-circuit: the right side runs only when it decides the result.
            let result = self.temp(Type::Bool);
            let left = self.value(lhs);
            self.fb.emit(Inst::Copy {
                dst: result,
                src: left,
            });
            let (right_block, join) = (self.fb.block(), self.fb.block());
            let (then, otherwise) = if op == B::And {
                (right_block, join)
            } else {
                (join, right_block)
            };
            self.fb.terminate(Terminator::Branch {
                cond: left,
                then,
                otherwise,
            });
            self.fb.switch_to(right_block);
            let right = self.value(rhs);
            self.fb.emit(Inst::Copy {
                dst: result,
                src: right,
            });
            self.goto(join);
            self.fb.switch_to(join);
            return result;
        }
        let left = self.value(lhs);
        let right = self.value(rhs);
        let result_ty = self.expr_type(id);
        self.operate(op, left, right, result_ty)
    }

    /// `left op right` with already-lowered, already-converted operands.
    fn operate(
        &mut self,
        op: ast::BinaryOp,
        left: LocalId,
        right: LocalId,
        result_ty: Type,
    ) -> LocalId {
        use ast::BinaryOp as B;
        if op == B::Add && result_ty == Type::Str {
            let (left, right) = (self.stringify(left), self.stringify(right));
            let dst = self.temp(Type::Str);
            self.fb.emit(Inst::Concat {
                dst,
                lhs: left,
                rhs: right,
            });
            return dst;
        }
        if let Type::Option(_) = self.fb.locals[left.0 as usize].ty {
            // Equal when both are null, or both hold equal values.
            let equal = self.temp(Type::Bool);
            let (left_null, right_null) = (self.temp(Type::Bool), self.temp(Type::Bool));
            self.fb.emit(Inst::IsNull {
                dst: left_null,
                src: left,
            });
            self.fb.emit(Inst::IsNull {
                dst: right_null,
                src: right,
            });
            let either = self.temp(Type::Bool);
            self.fb.emit(Inst::Binary {
                dst: either,
                op: BinOp::BitOr,
                lhs: left_null,
                rhs: right_null,
                overflow: Overflow::Wrap,
            });
            let (some_null, values, join) = (self.fb.block(), self.fb.block(), self.fb.block());
            self.fb.terminate(Terminator::Branch {
                cond: either,
                then: some_null,
                otherwise: values,
            });
            self.fb.switch_to(some_null);
            self.fb.emit(Inst::Binary {
                dst: equal,
                op: BinOp::Eq,
                lhs: left_null,
                rhs: right_null,
                overflow: Overflow::Wrap,
            });
            self.goto(join);
            self.fb.switch_to(values);
            let (a, b) = (self.unwrap(left), self.unwrap(right));
            let same = self.operate(B::Eq, a, b, Type::Bool);
            self.fb.emit(Inst::Copy {
                dst: equal,
                src: same,
            });
            self.goto(join);
            self.fb.switch_to(join);
            if op == B::Eq {
                return equal;
            }
            let dst = self.temp(Type::Bool);
            self.fb.emit(Inst::Unary {
                dst,
                op: UnOp::Not,
                src: equal,
                overflow: Overflow::Wrap,
            });
            return dst;
        }
        if let Type::Struct(id) = self.fb.locals[left.0 as usize].ty {
            // Field by field, through the generated function (Specification §13.2).
            let equal = self.temp(Type::Bool);
            let func = self.generated(Generated::StructEq(id));
            self.fb.emit(Inst::Call {
                dst: Some(equal),
                func,
                args: vec![left, right],
            });
            if op == B::Eq {
                return equal;
            }
            let dst = self.temp(Type::Bool);
            self.fb.emit(Inst::Unary {
                dst,
                op: UnOp::Not,
                src: equal,
                overflow: Overflow::Wrap,
            });
            return dst;
        }
        let ir_op = match op {
            B::Add => BinOp::Add,
            B::Sub => BinOp::Sub,
            B::Mul => BinOp::Mul,
            B::Div => BinOp::Div,
            B::Rem => BinOp::Rem,
            B::BitAnd => BinOp::BitAnd,
            B::BitOr => BinOp::BitOr,
            B::BitXor => BinOp::BitXor,
            B::Shl => BinOp::Shl,
            B::Shr => BinOp::Shr,
            B::Eq => BinOp::Eq,
            B::NotEq => BinOp::Ne,
            B::Lt => BinOp::Lt,
            B::LtEq => BinOp::Le,
            B::Gt => BinOp::Gt,
            B::GtEq => BinOp::Ge,
            B::And | B::Or | B::Coalesce => unreachable!("handled by binary()"),
        };
        let arithmetic = matches!(
            ir_op,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
        );
        let overflow = if arithmetic && result_ty.is_int() {
            self.overflow()
        } else {
            Overflow::Wrap
        };
        let dst = self.temp(result_ty);
        self.fb.emit(Inst::Binary {
            dst,
            op: ir_op,
            lhs: left,
            rhs: right,
            overflow,
        });
        dst
    }

    fn assign(&mut self, op: ast::AssignOp, target: ExprId, value: ExprId) -> LocalId {
        use ast::AssignOp as A;
        // Left to right: the target's array, index, or object, then the value.
        let place = self.place(target);
        if op == A::Coalesce {
            // `a ??= b`: assigns `b` only when `a` is null; the result is `a` afterwards.
            let old = self.read_place(&place);
            let ty = self.fb.locals[old.0 as usize].ty;
            let result = self.temp(ty);
            self.fb.emit(Inst::Copy {
                dst: result,
                src: old,
            });
            let is_null = self.temp(Type::Bool);
            self.fb.emit(Inst::IsNull {
                dst: is_null,
                src: old,
            });
            let (null, join) = (self.fb.block(), self.fb.block());
            self.fb.terminate(Terminator::Branch {
                cond: is_null,
                then: null,
                otherwise: join,
            });
            self.fb.switch_to(null);
            let new = self.value(value);
            let new = self.convert(new, ty);
            self.write_place(&place, new);
            self.fb.emit(Inst::Copy {
                dst: result,
                src: new,
            });
            self.goto(join);
            self.fb.switch_to(join);
            return result;
        }
        let result = if op == A::Assign {
            self.value(value)
        } else {
            let old = self.read_place(&place);
            let right = self.value(value);
            let ty = self.fb.locals[old.0 as usize].ty;
            let bin = match op {
                A::Add => ast::BinaryOp::Add,
                A::Sub => ast::BinaryOp::Sub,
                A::Mul => ast::BinaryOp::Mul,
                A::Div => ast::BinaryOp::Div,
                A::Rem => ast::BinaryOp::Rem,
                A::BitAnd => ast::BinaryOp::BitAnd,
                A::BitOr => ast::BinaryOp::BitOr,
                A::BitXor => ast::BinaryOp::BitXor,
                A::Shl => ast::BinaryOp::Shl,
                A::Shr => ast::BinaryOp::Shr,
                A::Assign | A::Coalesce => unreachable!("handled above"),
            };
            self.operate(bin, old, right, ty)
        };
        self.write_place(&place, result);
        result
    }

    /// The object of a member access: already evaluated by `?.`, or evaluated now.
    fn object_value(&mut self, object: ExprId) -> LocalId {
        match self.receivers.get(&object) {
            Some(&value) => value,
            None => self.value(object),
        }
    }

    /// `object?.member`: null when the object is, and otherwise `member(object)`, which
    /// then sees the object as present. Method arguments run only for a present object.
    fn null_safe(
        &mut self,
        id: ExprId,
        object: ExprId,
        member: impl FnOnce(&mut Self) -> Option<LocalId>,
    ) -> Option<LocalId> {
        let value = self.value(object);
        let result_ty = self.expr_type(id);
        if !matches!(
            self.fb.locals[value.0 as usize].ty,
            Type::Option(_) | Type::Object | Type::Array(_)
        ) {
            // A value that is never null here, such as a narrowed variable: no test.
            self.receivers.insert(object, value);
            let produced = member(self);
            self.receivers.remove(&object);
            return match produced {
                Some(produced) if result_ty != Type::Void => {
                    Some(self.convert(produced, result_ty))
                }
                _ => None,
            };
        }
        let result = (result_ty != Type::Void).then(|| self.temp(result_ty));
        let is_null = self.temp(Type::Bool);
        self.fb.emit(Inst::IsNull {
            dst: is_null,
            src: value,
        });
        let (null, some, join) = (self.fb.block(), self.fb.block(), self.fb.block());
        self.fb.terminate(Terminator::Branch {
            cond: is_null,
            then: null,
            otherwise: some,
        });
        self.fb.switch_to(null);
        if let Some(result) = result {
            self.fb.emit(Inst::Null { dst: result });
        }
        self.goto(join);
        self.fb.switch_to(some);
        let present = self.unwrap(value);
        self.receivers.insert(object, present);
        let produced = member(self);
        self.receivers.remove(&object);
        if let (Some(result), Some(produced)) = (result, produced) {
            let produced = self.convert(produced, result_ty);
            self.fb.emit(Inst::Copy {
                dst: result,
                src: produced,
            });
        }
        self.goto(join);
        self.fb.switch_to(join);
        result
    }

    /// Leaves the `try` statements entered after loop `target` began, for `break` and
    /// `continue`.
    fn leave_tries_to_loop(&mut self, target: usize) {
        let keep = self
            .tries
            .iter()
            .position(|frame| frame.loops > target)
            .unwrap_or(self.tries.len());
        self.leave_tries(keep);
    }

    /// Runs what leaving the innermost `try` statements needs, down to `keep` statements:
    /// popping their handlers and running their `finally` blocks or closing resources.
    fn leave_tries(&mut self, keep: usize) {
        let mut index = self.tries.len();
        while index > keep && !self.fb.is_terminated() {
            index -= 1;
            let frame = self.tries[index];
            if frame.protected {
                self.fb.emit(Inst::TryExit);
            }
            if let Some(cleanup) = frame.cleanup {
                // The cleanup runs outside the statements being left.
                let inner = self.tries.split_off(index);
                self.cleanup(cleanup);
                self.tries.extend(inner);
            }
        }
    }

    fn cleanup(&mut self, cleanup: Cleanup<'a>) {
        match cleanup {
            Cleanup::Finally(block) => self.block(block),
            Cleanup::Close(slot) => self.close(slot),
        }
    }

    /// `resource.close()`, through the `Closeable` interface.
    fn close(&mut self, slot: LocalId) {
        let closeable = self
            .checked
            .defs
            .iter()
            .position(|d| d.name == "Closeable" && d.kind == DefKind::Interface)
            .map(|i| DefId(i as u32))
            .expect("lynx:core declares Closeable");
        let close = self.checked.defs[closeable.0 as usize].vtable[0];
        let slot_number = self.checked.functions[close.0 as usize]
            .slot
            .expect("interface methods have slots");
        let resource = self.temp(self.fb.locals[slot.0 as usize].ty);
        self.fb.emit(Inst::Copy {
            dst: resource,
            src: slot,
        });
        let resource = self.convert(resource, Type::Object);
        self.fb.emit(Inst::CallInterface {
            dst: None,
            interface: self.ir_interface(closeable),
            slot: slot_number,
            args: vec![resource],
        });
    }

    /// `try`/`catch`/`finally` (Specification §20.1). The body runs in a protected region;
    /// its handler tries the catch clauses in order, and rethrows when none matches. A
    /// `finally` block is lowered on every path out: the normal end, each catch, the
    /// rethrow, an exception in a catch, and `return`, `break`, and `continue`.
    fn try_statement(&mut self, attempt: &'a ast::Try) {
        let after = self.fb.block();
        if attempt.catches.is_empty() && attempt.finally.is_none() {
            self.resources(&attempt.resources, &attempt.body);
            self.goto(after);
            self.fb.switch_to(after);
            return;
        }
        let finally = attempt.finally.as_ref();
        let handler = self.fb.block();
        self.fb.emit(Inst::TryEnter { handler });
        self.tries.push(TryFrame {
            loops: self.loops.len(),
            protected: true,
            cleanup: finally.map(Cleanup::Finally),
        });
        self.resources(&attempt.resources, &attempt.body);
        self.tries.pop();
        if !self.fb.is_terminated() {
            self.fb.emit(Inst::TryExit);
            if let Some(finally) = finally {
                self.block(finally);
            }
            self.goto(after);
        }

        self.fb.switch_to(handler);
        let exception = self.temp(Type::Object);
        self.fb.emit(Inst::CatchValue { dst: exception });
        for catch in &attempt.catches {
            let (matched, next) = (self.fb.block(), self.fb.block());
            for &written in &catch.types {
                let target = self.checked.resolved_types[&written];
                let (test, _) = self.type_test(target);
                let is = self.temp(Type::Bool);
                self.fb.emit(Inst::InstanceOf {
                    dst: is,
                    object: exception,
                    test,
                });
                let other = self.fb.block();
                self.fb.terminate(Terminator::Branch {
                    cond: is,
                    then: matched,
                    otherwise: other,
                });
                self.fb.switch_to(other);
            }
            self.goto(next);
            self.fb.switch_to(matched);
            let sema_local = self.local_by_span[&at(catch.name.span)];
            self.declare(sema_local, Type::Object, Some(catch.name.name.clone()));
            self.init_local(sema_local, Some(exception));
            match finally {
                Some(finally) => {
                    // An exception in the catch still runs `finally`, then goes on.
                    let inner = self.fb.block();
                    self.fb.emit(Inst::TryEnter { handler: inner });
                    self.tries.push(TryFrame {
                        loops: self.loops.len(),
                        protected: true,
                        cleanup: Some(Cleanup::Finally(finally)),
                    });
                    self.block(&catch.body);
                    self.tries.pop();
                    if !self.fb.is_terminated() {
                        self.fb.emit(Inst::TryExit);
                        self.block(finally);
                        self.goto(after);
                    }
                    self.fb.switch_to(inner);
                    let again = self.temp(Type::Object);
                    self.fb.emit(Inst::CatchValue { dst: again });
                    self.block(finally);
                    if !self.fb.is_terminated() {
                        self.fb.terminate(Terminator::Throw(again));
                    }
                }
                None => {
                    self.block(&catch.body);
                    self.goto(after);
                }
            }
            self.fb.switch_to(next);
        }
        // No clause matched: run `finally`, then the exception goes on.
        if let Some(finally) = finally {
            self.block(finally);
        }
        if !self.fb.is_terminated() {
            self.fb.terminate(Terminator::Throw(exception));
        }
        self.fb.switch_to(after);
    }

    /// Try-with-resources (Specification §20.5): each resource is closed when the code
    /// after it leaves, in reverse order. When the code throws and `close()` throws too,
    /// the first exception goes on.
    fn resources(&mut self, resources: &'a [ast::VarDecl], body: &'a ast::Block) {
        let Some((first, rest)) = resources.split_first() else {
            self.block(body);
            return;
        };
        self.local_var(first);
        let slot = self.locals[&self.local_by_span[&at(first.name.span)]];
        let (handler, after) = (self.fb.block(), self.fb.block());
        self.fb.emit(Inst::TryEnter { handler });
        self.tries.push(TryFrame {
            loops: self.loops.len(),
            protected: true,
            cleanup: Some(Cleanup::Close(slot)),
        });
        self.resources(rest, body);
        self.tries.pop();
        if !self.fb.is_terminated() {
            self.fb.emit(Inst::TryExit);
            self.close(slot);
            self.goto(after);
        }
        self.fb.switch_to(handler);
        let exception = self.temp(Type::Object);
        self.fb.emit(Inst::CatchValue { dst: exception });
        let quiet = self.fb.block();
        self.fb.emit(Inst::TryEnter { handler: quiet });
        self.close(slot);
        self.fb.emit(Inst::TryExit);
        self.fb.terminate(Terminator::Throw(exception));
        self.fb.switch_to(quiet);
        let ignored = self.temp(Type::Object);
        self.fb.emit(Inst::CatchValue { dst: ignored });
        self.fb.terminate(Terminator::Throw(exception));
        self.fb.switch_to(after);
    }

    /// Evaluates the parts of an assignment target once.
    fn place(&mut self, target: ExprId) -> Place {
        match &self.ast[target].kind {
            ExprKind::Index { object, index } => Place::Element {
                array: self.value(*object),
                index: self.value(*index),
            },
            ExprKind::Member { object, .. } => match self.checked.resolutions[&target] {
                Resolution::Field(owner, field) if self.is_class(owner) => Place::ObjectField {
                    object: self.value(*object),
                    class: self.owner_class(Some(*object), owner),
                    field: self.inherited_fields(owner) + field,
                },
                Resolution::Field(owner, field) => {
                    let s = self.owner_struct(Some(*object), owner);
                    let ty = self.program.structs[s.0 as usize].fields[field as usize].ty;
                    Place::StructField {
                        base: Box::new(self.place(*object)),
                        field,
                        ty,
                    }
                }
                _ => Place::Named(target),
            },
            _ => Place::Named(target),
        }
    }

    fn read_place(&mut self, place: &Place) -> LocalId {
        match place {
            Place::Named(expr) => self.read(*expr),
            Place::Element { array, index } => {
                let Type::Array(id) = self.fb.locals[array.0 as usize].ty else {
                    unreachable!("checked: an array")
                };
                let dst = self.temp(self.program.element(id));
                self.fb.emit(Inst::ArrayGet {
                    dst,
                    array: *array,
                    index: *index,
                });
                dst
            }
            Place::ObjectField {
                object,
                class,
                field,
            } => {
                let ty = self.program.classes[class.0 as usize].fields[*field as usize].ty;
                let dst = self.temp(ty);
                self.fb.emit(Inst::GetField {
                    dst,
                    object: *object,
                    class: *class,
                    field: *field,
                });
                dst
            }
            Place::StructField { base, field, ty } => {
                let src = self.read_place(base);
                let dst = self.temp(*ty);
                self.fb.emit(Inst::Field {
                    dst,
                    src,
                    field: *field,
                });
                dst
            }
        }
    }

    fn write_place(&mut self, place: &Place, value: LocalId) {
        match place {
            Place::Named(expr) => self.write(*expr, value),
            Place::Element { array, index } => self.fb.emit(Inst::ArraySet {
                array: *array,
                index: *index,
                src: value,
            }),
            Place::ObjectField {
                object,
                class,
                field,
            } => self.fb.emit(Inst::PutField {
                object: *object,
                class: *class,
                field: *field,
                src: value,
            }),
            Place::StructField { base, field, .. } => {
                // A struct is a value: change it where it lives. A variable or `this` changes
                // in place; anything else is read, changed, and written back (`a.b.c = 1`).
                if let Some(slot) = self.slot_of(base) {
                    self.fb.emit(Inst::SetField {
                        dst: slot,
                        field: *field,
                        src: value,
                    });
                    return;
                }
                let copy = self.read_place(base);
                self.fb.emit(Inst::SetField {
                    dst: copy,
                    field: *field,
                    src: value,
                });
                self.write_place(base, copy);
            }
        }
    }

    /// The slot of a place that is a local variable or `this`.
    fn slot_of(&self, place: &Place) -> Option<LocalId> {
        let Place::Named(expr) = place else {
            return None;
        };
        match (&self.ast[*expr].kind, self.checked.resolutions.get(expr)) {
            (ExprKind::This, _) => self.this,
            (ExprKind::Name { .. }, Some(Resolution::Local(local)))
                if !self.cells.contains_key(local) =>
            {
                Some(self.locals[local])
            }
            _ => None,
        }
    }

    /// A new array holding `values`.
    fn array_of(&mut self, ty: Type, values: Vec<LocalId>) -> LocalId {
        let len = self.constant(Type::I32, Const::Int(values.len() as i128));
        let dst = self.temp(ty);
        self.fb.emit(Inst::NewArray {
            dst,
            len,
            unset: false,
        });
        for (i, value) in values.into_iter().enumerate() {
            let index = self.constant(Type::I32, Const::Int(i as i128));
            self.fb.emit(Inst::ArraySet {
                array: dst,
                index,
                src: value,
            });
        }
        dst
    }

    /// Runs `body` for each index of `array`, in order.
    fn for_each_index(&mut self, array: LocalId, mut body: impl FnMut(&mut Self, LocalId)) {
        let len = self.temp(Type::I32);
        self.fb.emit(Inst::ArrayLength { dst: len, array });
        let index = self.constant(Type::I32, Const::Int(0));
        let (head, block, exit) = (self.fb.block(), self.fb.block(), self.fb.block());
        self.goto(head);
        self.fb.switch_to(head);
        let more = self.temp(Type::Bool);
        self.fb.emit(Inst::Binary {
            dst: more,
            op: BinOp::Lt,
            lhs: index,
            rhs: len,
            overflow: Overflow::Wrap,
        });
        self.fb.terminate(Terminator::Branch {
            cond: more,
            then: block,
            otherwise: exit,
        });
        self.fb.switch_to(block);
        body(self, index);
        let one = self.constant(Type::I32, Const::Int(1));
        // Below the length, so it cannot overflow.
        self.fb.emit(Inst::Binary {
            dst: index,
            op: BinOp::Add,
            lhs: index,
            rhs: one,
            overflow: Overflow::Wrap,
        });
        self.goto(head);
        self.fb.switch_to(exit);
    }

    fn call(&mut self, id: ExprId, callee: ExprId, args: &[ExprId]) -> Option<LocalId> {
        match self.checked.resolutions[&callee] {
            Resolution::Intrinsic(Intrinsic::TypeName) => {
                let object = self.value(args[0]);
                let dst = self.temp(Type::Str);
                self.fb.emit(Inst::TypeName { dst, object });
                Some(dst)
            }
            Resolution::Intrinsic(Intrinsic::UncheckedValue) => {
                // The value without a null check: when `T` is itself nullable, the
                // `T?` and `T` are the same and nothing changes.
                let value = self.value(args[0]);
                let target = self.expr_type(id);
                if self.fb.locals[value.0 as usize].ty == target {
                    return Some(value);
                }
                Some(self.unwrap(value))
            }
            Resolution::Intrinsic(Intrinsic::CopyArray) => {
                let values: Vec<LocalId> = args.iter().map(|&arg| self.value(arg)).collect();
                self.fb.emit(Inst::ArrayCopy {
                    args: values.try_into().expect("checked: five arguments"),
                });
                None
            }
            Resolution::Intrinsic(Intrinsic::ClearElement) => {
                let array = self.value(args[0]);
                let index = self.value(args[1]);
                let Type::Array(id) = self.fb.locals[array.0 as usize].ty else {
                    unreachable!("checked: an array")
                };
                // Locals start with their type's zero value, and nothing sets this one.
                let src = self.temp(self.program.element(id));
                self.fb.emit(Inst::ArraySet { array, index, src });
                None
            }
            Resolution::Intrinsic(Intrinsic::StackTrace) => {
                let dst = self.temp(Type::Str);
                self.fb.emit(Inst::StackTrace { dst });
                Some(dst)
            }
            Resolution::Intrinsic(intrinsic) => {
                let src = args.first().map(|&arg| {
                    let value = self.value(arg);
                    self.stringify(value)
                });
                self.fb.emit(Inst::Print {
                    src,
                    newline: intrinsic != Intrinsic::Print,
                    error: intrinsic == Intrinsic::PrintError,
                });
                None
            }
            Resolution::Function(function) => {
                let sig = &self.checked.functions[function.0 as usize];
                let type_args = self.recorded_args(callee);
                let mut operands = Vec::new();
                let mut virtual_slot = None;
                let mut interface = None;
                if sig.kind == FnKind::Constructor {
                    // `this(...)` or `super(...)`: the same object, another constructor.
                    operands.push(self.this.expect("constructor calls are in constructors"));
                }
                if sig.kind == FnKind::Method {
                    let via_super = matches!(
                        &self.ast[callee].kind,
                        ExprKind::Member { object, .. } if matches!(self.ast[*object].kind, ExprKind::Super)
                    );
                    // Final methods have one implementation, and `super.m()` means a
                    // specific one: both are direct calls.
                    if !via_super && !sig.is_final {
                        virtual_slot = sig.slot;
                    }
                    let owner = sig.owner.expect("methods have an owner");
                    if self.checked.defs[owner.0 as usize].kind == DefKind::Interface {
                        interface = Some(self.ir_interface(owner));
                    }
                    // A value of a type parameter calls what its type argument has.
                    if let ExprKind::Member { object, .. } = &self.ast[callee].kind {
                        if let Some(result) = self.call_on_param(*object, function, args) {
                            return result;
                        }
                    }
                    let receiver = match &self.ast[callee].kind {
                        ExprKind::Member { object, .. } => self.object_value(*object),
                        _ => {
                            let this = self.this.expect("checked: methods by name need `this`");
                            let copy = self.temp(self.fb.locals[this.0 as usize].ty);
                            self.fb.emit(Inst::Copy {
                                dst: copy,
                                src: this,
                            });
                            copy
                        }
                    };
                    operands.push(receiver);
                }
                operands.extend(args.iter().map(|&arg| self.value(arg)));
                let args = operands;
                let func = self.func(function, type_args);
                // Class constructors return nothing: they initialize an object.
                let ret = self.program.functions[func.0 as usize].ret;
                let dst = (ret != Type::Void).then(|| self.temp(ret));
                match (interface, virtual_slot) {
                    (Some(interface), Some(slot)) => self.fb.emit(Inst::CallInterface {
                        dst,
                        interface,
                        slot,
                        args,
                    }),
                    (None, Some(slot)) => self.fb.emit(Inst::CallVirtual {
                        dst,
                        slot,
                        args,
                        method: Some(func),
                    }),
                    (_, None) => self.fb.emit(Inst::Call { dst, func, args }),
                }
                dst
            }
            Resolution::Method(BuiltinMethod::Values) => {
                // Every constant of the enum, in order.
                let ty = self.expr_type(id);
                let Type::Array(array) = ty else {
                    unreachable!("checked: `values()` returns an array")
                };
                let Type::Enum(e) = self.program.element(array) else {
                    unreachable!("checked: of an enum")
                };
                let count = self.program.enums[e.0 as usize].constants.len();
                let values = (0..count)
                    .map(|i| self.constant(Type::Enum(e), Const::Int(i as i128)))
                    .collect();
                Some(self.array_of(ty, values))
            }
            Resolution::Method(method) => {
                let ExprKind::Member { object, .. } = &self.ast[callee].kind else {
                    unreachable!("methods are called through member expressions")
                };
                let receiver = self.object_value(*object);
                if let Type::Array(_) = self.fb.locals[receiver.0 as usize].ty {
                    if method == BuiltinMethod::Length {
                        let dst = self.temp(Type::I32);
                        self.fb.emit(Inst::ArrayLength {
                            dst,
                            array: receiver,
                        });
                        return Some(dst);
                    }
                }
                let op = match method {
                    BuiltinMethod::ToString | BuiltinMethod::Name => {
                        return Some(self.stringify(receiver));
                    }
                    BuiltinMethod::HashCode => return Some(self.hash_value(receiver)),
                    BuiltinMethod::Equals => {
                        let other = self.value(args[0]);
                        return Some(self.equal_values(receiver, other));
                    }
                    BuiltinMethod::Chars => {
                        let ty = self.expr_type(id);
                        let dst = self.temp(ty);
                        self.fb.emit(Inst::StringChars { dst, src: receiver });
                        return Some(dst);
                    }
                    BuiltinMethod::Wrapping(op)
                    | BuiltinMethod::Checked(op)
                    | BuiltinMethod::Saturating(op) => {
                        let other = self.value(args[0]);
                        let result_ty = self.expr_type(id);
                        return Some(self.integer_method(method, op, receiver, other, result_ty));
                    }
                    BuiltinMethod::Ordinal => return Some(self.convert(receiver, Type::I32)),
                    BuiltinMethod::Values => unreachable!("handled above"),
                    BuiltinMethod::Length => StrOp::Length,
                    BuiltinMethod::IsEmpty => StrOp::IsEmpty,
                    BuiltinMethod::Trim => StrOp::Trim,
                    BuiltinMethod::ToUpperCase => StrOp::ToUpperCase,
                    BuiltinMethod::ToLowerCase => StrOp::ToLowerCase,
                    BuiltinMethod::Contains => StrOp::Contains,
                    BuiltinMethod::StartsWith => StrOp::StartsWith,
                    BuiltinMethod::EndsWith => StrOp::EndsWith,
                    BuiltinMethod::IndexOf => StrOp::IndexOf,
                    BuiltinMethod::Substring => StrOp::Substring,
                    BuiltinMethod::CompareTo => {
                        let other = self.value(args[0]);
                        return Some(self.compare(receiver, other));
                    }
                };
                let mut operands = vec![receiver];
                operands.extend(args.iter().map(|&arg| self.value(arg)));
                let dst = self.temp(op.result());
                self.fb.emit(Inst::StrOp {
                    dst,
                    op,
                    args: operands,
                });
                Some(dst)
            }
            Resolution::Local(_)
            | Resolution::Global(_)
            | Resolution::Field(..)
            | Resolution::EnumConstant(..) => {
                unreachable!("checked: only functions are called")
            }
        }
    }

    /// A method called on a value whose declared type is a type parameter, when its type
    /// argument is a primitive or a struct, which have no method tables: `compareTo` of a
    /// number, or the struct's own implementation. `None` for objects, called as usual.
    fn call_on_param(
        &mut self,
        object: ExprId,
        method: FnId,
        args: &[ExprId],
    ) -> Option<Option<LocalId>> {
        let declared = *self.checked.expr_types.get(&object)?;
        let declared = match self.types.kind(declared) {
            TyKind::Nullable(inner) => *inner,
            _ => declared,
        };
        if !matches!(self.types.kind(declared), TyKind::Param { .. }) {
            return None;
        }
        let ty = self.concrete(declared);
        match self.types.kind(ty).clone() {
            TyKind::Primitive(_) => {
                // Only `Comparable.compareTo` reaches a primitive.
                let receiver = self.value(object);
                let other = self.value(args[0]);
                Some(Some(self.compare(receiver, other)))
            }
            TyKind::Struct { id, .. } => {
                let sig = &self.checked.functions[method.0 as usize];
                let (owner, slot) = (sig.owner?, sig.slot);
                let implementation = if Some(DefId(id)) == Some(owner) {
                    Some(method)
                } else {
                    self.checked.defs[id as usize]
                        .itables
                        .iter()
                        .find(|(interface, _)| *interface == owner)
                        .and_then(|(_, slots)| slots[slot? as usize])
                }?;
                let func = self.method_for(ty, implementation)?;
                let mut operands = vec![self.value(object)];
                operands.extend(args.iter().map(|&arg| self.value(arg)));
                let ret = self.program.functions[func.0 as usize].ret;
                let dst = (ret != Type::Void).then(|| self.temp(ret));
                self.fb.emit(Inst::Call {
                    dst,
                    func,
                    args: operands,
                });
                Some(dst)
            }
            _ => None,
        }
    }

    /// `hashCode()` of any value (Specification §4.5): objects through their method table,
    /// structs through their own `hashCode()` or their fields, `null` as 0.
    fn hash_value(&mut self, value: LocalId) -> LocalId {
        let ty = self.fb.locals[value.0 as usize].ty;
        match ty {
            Type::Object | Type::Array(_) | Type::Option(_) => {
                // Null hashes to 0; anything else by its own rule.
                let result = self.temp(Type::I32);
                let is_null = self.temp(Type::Bool);
                self.fb.emit(Inst::IsNull {
                    dst: is_null,
                    src: value,
                });
                let (null, present, join) = (self.fb.block(), self.fb.block(), self.fb.block());
                self.fb.terminate(Terminator::Branch {
                    cond: is_null,
                    then: null,
                    otherwise: present,
                });
                self.fb.switch_to(null);
                let zero = self.constant(Type::I32, Const::Int(0));
                self.fb.emit(Inst::Copy {
                    dst: result,
                    src: zero,
                });
                self.goto(join);
                self.fb.switch_to(present);
                let hash = match ty {
                    Type::Object => {
                        let dst = self.temp(Type::I32);
                        self.fb.emit(Inst::CallVirtual {
                            dst: Some(dst),
                            slot: 1,
                            args: vec![value],
                            method: None,
                        });
                        dst
                    }
                    // Arrays are equal only to themselves, so their length is a valid hash.
                    Type::Array(_) => {
                        let dst = self.temp(Type::I32);
                        self.fb.emit(Inst::ArrayLength { dst, array: value });
                        dst
                    }
                    _ => {
                        let inner = self.unwrap(value);
                        self.hash_value(inner)
                    }
                };
                self.fb.emit(Inst::Copy {
                    dst: result,
                    src: hash,
                });
                self.goto(join);
                self.fb.switch_to(join);
                result
            }
            Type::Struct(id) => {
                let (def, args) = self.struct_defs[id.0 as usize].clone();
                let own = self.checked.defs[def.0 as usize]
                    .methods
                    .get("hashCode")
                    .and_then(|list| {
                        list.iter()
                            .copied()
                            .find(|&f| self.checked.functions[f.0 as usize].params.is_empty())
                    });
                let func = match own {
                    Some(f) => self.func(f, args),
                    None => self.generated(Generated::StructHash(id)),
                };
                let dst = self.temp(Type::I32);
                self.fb.emit(Inst::Call {
                    dst: Some(dst),
                    func,
                    args: vec![value],
                });
                dst
            }
            Type::Enum(_) => self.convert(value, Type::I32),
            _ => {
                let dst = self.temp(Type::I32);
                self.fb.emit(Inst::Hash { dst, src: value });
                dst
            }
        }
    }

    /// `a.equals(b)` of any value: `Object.equals` for objects (`null` equals only
    /// `null`), `==` for everything else.
    fn equal_values(&mut self, a: LocalId, b: LocalId) -> LocalId {
        if self.fb.locals[a.0 as usize].ty != Type::Object {
            return self.operate(ast::BinaryOp::Eq, a, b, Type::Bool);
        }
        let result = self.temp(Type::Bool);
        let a_null = self.temp(Type::Bool);
        self.fb.emit(Inst::IsNull {
            dst: a_null,
            src: a,
        });
        let (null, present, join) = (self.fb.block(), self.fb.block(), self.fb.block());
        self.fb.terminate(Terminator::Branch {
            cond: a_null,
            then: null,
            otherwise: present,
        });
        self.fb.switch_to(null);
        self.fb.emit(Inst::IsNull {
            dst: result,
            src: b,
        });
        self.goto(join);
        self.fb.switch_to(present);
        self.fb.emit(Inst::CallVirtual {
            dst: Some(result),
            slot: 2,
            args: vec![a, b],
            method: None,
        });
        self.goto(join);
        self.fb.switch_to(join);
        result
    }

    /// `a.wrappingAdd(b)`, `a.checkedAdd(b)`, `a.saturatingAdd(b)`, and their relatives.
    fn integer_method(
        &mut self,
        method: BuiltinMethod,
        op: ArithmeticOp,
        a: LocalId,
        b: LocalId,
        result_ty: Type,
    ) -> LocalId {
        let ty = self.fb.locals[a.0 as usize].ty;
        let op = match op {
            ArithmeticOp::Add => BinOp::Add,
            ArithmeticOp::Sub => BinOp::Sub,
            ArithmeticOp::Mul => BinOp::Mul,
        };
        if let BuiltinMethod::Wrapping(_) = method {
            let dst = self.temp(ty);
            self.fb.emit(Inst::Binary {
                dst,
                op,
                lhs: a,
                rhs: b,
                overflow: Overflow::Wrap,
            });
            return dst;
        }
        let (value, overflowed) = (self.temp(ty), self.temp(Type::Bool));
        self.fb.emit(Inst::CheckedBinary {
            dst: value,
            overflowed,
            op,
            lhs: a,
            rhs: b,
        });
        let result = self.temp(result_ty);
        let (over, fine, join) = (self.fb.block(), self.fb.block(), self.fb.block());
        self.fb.terminate(Terminator::Branch {
            cond: overflowed,
            then: over,
            otherwise: fine,
        });
        self.fb.switch_to(fine);
        let fine_value = if let BuiltinMethod::Checked(_) = method {
            let dst = self.temp(result_ty);
            self.fb.emit(Inst::Wrap { dst, src: value });
            dst
        } else {
            value
        };
        self.fb.emit(Inst::Copy {
            dst: result,
            src: fine_value,
        });
        self.goto(join);
        self.fb.switch_to(over);
        if let BuiltinMethod::Checked(_) = method {
            self.fb.emit(Inst::Null { dst: result });
        } else {
            // The limit the exact result went past.
            let (bits, signed) = ty.int().expect("checked: an integer type");
            let (min, max) = if signed {
                (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
            } else {
                (0, (1i128 << bits) - 1)
            };
            let high = self.constant(ty, Const::Int(max));
            let low = self.constant(ty, Const::Int(min));
            // Whether the exact result was above the type's range (else below it).
            let zero = self.constant(ty, Const::Int(0));
            let above = match (op, signed) {
                (BinOp::Sub, false) => None,
                (_, false) => Some(self.constant(Type::Bool, Const::Bool(true))),
                (BinOp::Add, true) => Some(self.compare_op(BinOp::Gt, b, zero)),
                (BinOp::Sub, true) => Some(self.compare_op(BinOp::Lt, b, zero)),
                (_, true) => {
                    let a_negative = self.compare_op(BinOp::Lt, a, zero);
                    let b_negative = self.compare_op(BinOp::Lt, b, zero);
                    Some(self.compare_op(BinOp::Eq, a_negative, b_negative))
                }
            };
            match above {
                None => self.fb.emit(Inst::Copy {
                    dst: result,
                    src: low,
                }),
                Some(above) => {
                    let (to_high, to_low) = (self.fb.block(), self.fb.block());
                    self.fb.terminate(Terminator::Branch {
                        cond: above,
                        then: to_high,
                        otherwise: to_low,
                    });
                    self.fb.switch_to(to_high);
                    self.fb.emit(Inst::Copy {
                        dst: result,
                        src: high,
                    });
                    self.goto(join);
                    self.fb.switch_to(to_low);
                    self.fb.emit(Inst::Copy {
                        dst: result,
                        src: low,
                    });
                }
            }
        }
        self.goto(join);
        self.fb.switch_to(join);
        result
    }

    /// A comparison of two values of the same type.
    fn compare_op(&mut self, op: BinOp, a: LocalId, b: LocalId) -> LocalId {
        let dst = self.temp(Type::Bool);
        self.fb.emit(Inst::Binary {
            dst,
            op,
            lhs: a,
            rhs: b,
            overflow: Overflow::Wrap,
        });
        dst
    }

    /// `a.compareTo(b)` of numbers, characters, and strings: -1, 0, or 1.
    fn compare(&mut self, a: LocalId, b: LocalId) -> LocalId {
        if self.fb.locals[a.0 as usize].ty == Type::Str {
            let dst = self.temp(Type::I32);
            self.fb.emit(Inst::StrOp {
                dst,
                op: StrOp::CompareTo,
                args: vec![a, b],
            });
            return dst;
        }
        let result = self.temp(Type::I32);
        let (less, not_less, greater, not_greater, done) = (
            self.fb.block(),
            self.fb.block(),
            self.fb.block(),
            self.fb.block(),
            self.fb.block(),
        );
        let test = |lowerer: &mut Self, op: BinOp| {
            let dst = lowerer.temp(Type::Bool);
            lowerer.fb.emit(Inst::Binary {
                dst,
                op,
                lhs: a,
                rhs: b,
                overflow: Overflow::Wrap,
            });
            dst
        };
        let is_less = test(self, BinOp::Lt);
        self.fb.terminate(Terminator::Branch {
            cond: is_less,
            then: less,
            otherwise: not_less,
        });
        self.fb.switch_to(less);
        let minus_one = self.constant(Type::I32, Const::Int(-1));
        self.fb.emit(Inst::Copy {
            dst: result,
            src: minus_one,
        });
        self.goto(done);
        self.fb.switch_to(not_less);
        let is_greater = test(self, BinOp::Gt);
        self.fb.terminate(Terminator::Branch {
            cond: is_greater,
            then: greater,
            otherwise: not_greater,
        });
        self.fb.switch_to(greater);
        let one = self.constant(Type::I32, Const::Int(1));
        self.fb.emit(Inst::Copy {
            dst: result,
            src: one,
        });
        self.goto(done);
        self.fb.switch_to(not_greater);
        let zero = self.constant(Type::I32, Const::Int(0));
        self.fb.emit(Inst::Copy {
            dst: result,
            src: zero,
        });
        self.goto(done);
        self.fb.switch_to(done);
        result
    }

    /// The generated function for `which`, declared now and built at the end.
    fn generated(&mut self, which: Generated) -> FuncId {
        if let Some(&id) = self.generated.get(&which) {
            return id;
        }
        let (name, symbol, params, ret) = match which {
            Generated::StructToString(s) => (
                format!("{}.toString", self.program.structs[s.0 as usize].name),
                format!("lx__str_S{}", s.0),
                vec![Type::Struct(s)],
                Type::Str,
            ),
            Generated::StructEq(s) => (
                format!("{}.==", self.program.structs[s.0 as usize].name),
                format!("lx__eq_S{}", s.0),
                vec![Type::Struct(s), Type::Struct(s)],
                Type::Bool,
            ),
            Generated::StructHash(s) => (
                format!("{}.hashCode", self.program.structs[s.0 as usize].name),
                format!("lx__hash_S{}", s.0),
                vec![Type::Struct(s)],
                Type::I32,
            ),
            Generated::EnumName(e) => (
                format!("{}.name", self.program.enums[e.0 as usize].name),
                format!("lx__name_E{}", e.0),
                vec![Type::Enum(e)],
                Type::Str,
            ),
            Generated::ArrayToString(a) => (
                format!("{}.toString", self.program.type_name(Type::Array(a))),
                format!("lx__arrstr_A{}", a.0),
                vec![Type::Array(a)],
                Type::Str,
            ),
            Generated::BoxToString(s) => (
                format!(
                    "{}(boxed).toString",
                    self.program.structs[s.0 as usize].name
                ),
                format!("lx__boxstr_S{}", s.0),
                vec![Type::Object],
                Type::Str,
            ),
            Generated::BoxMethod(s, f) => {
                let method = &self.program.functions[f as usize];
                let mut params: Vec<Type> = method
                    .params
                    .iter()
                    .map(|&p| method.local_type(p))
                    .collect();
                params[0] = Type::Object;
                (
                    format!("{}(boxed)", method.name),
                    format!("lx__box_S{}_{}", s.0, method.symbol),
                    params,
                    method.ret,
                )
            }
        };
        let id = FuncId(self.program.functions.len() as u32);
        self.program.functions.push(Function {
            name,
            symbol,
            params: (0..params.len() as u32).map(LocalId).collect(),
            ret,
            locals: params
                .into_iter()
                .map(|ty| LocalDecl { ty, name: None })
                .collect(),
            blocks: Vec::new(),
            native: false,
            is_abstract: false,
            span: None,
        });
        self.generated.insert(which, id);
        self.pending.push((which, id));
        id
    }

    /// The runtime test for a type, and the struct to unbox for a struct type (whose values
    /// are boxes when they are seen as objects).
    fn type_test(&mut self, target: Ty) -> (TypeTest, Option<StructId>) {
        let target = self.concrete(target);
        match self.types.kind(target).clone() {
            TyKind::Class { .. } => (TypeTest::Class(self.class_for(target)), None),
            TyKind::Interface { id, .. } => {
                (TypeTest::Interface(self.ir_interface(DefId(id))), None)
            }
            TyKind::Struct { .. } => {
                let s = self.struct_for(target);
                (TypeTest::Class(self.box_class(s)), Some(s))
            }
            other => unreachable!(
                "checked: type tests are on classes, interfaces, and structs, not {other:?}"
            ),
        }
    }

    fn unbox(&mut self, object: LocalId, id: StructId) -> LocalId {
        let class = self.box_class(id);
        let dst = self.temp(Type::Struct(id));
        self.fb.emit(Inst::GetField {
            dst,
            object,
            class,
            field: 0,
        });
        dst
    }

    /// Gives a pattern's variable the matched object, unboxed for a struct.
    fn bind_pattern(
        &mut self,
        name: &ast::Ident,
        target: Ty,
        object: LocalId,
        boxed: Option<StructId>,
    ) {
        let sema_local = self.local_by_span[&at(name.span)];
        let ty = self.ir_type(target).expect("checked pattern type");
        if !self.locals.contains_key(&sema_local) {
            self.declare(sema_local, ty, Some(name.name.clone()));
        }
        let value = match boxed {
            Some(s) => self.unbox(object, s),
            None => object,
        };
        self.init_local(sema_local, Some(value));
    }

    /// The class of boxed values of a struct: one field holding the value, `toString()`
    /// showing the struct's text, and a method table for each interface the struct
    /// implements, whose methods unbox the value.
    fn box_class(&mut self, id: StructId) -> ClassId {
        if let Some(&class) = self.boxes.get(&id) {
            return class;
        }
        let (def, args) = self.struct_defs[id.0 as usize].clone();
        let struct_ty = self.checked.defs[def.0 as usize].ty;
        let struct_ty = self.types.with_args(struct_ty, args);
        let class = ClassId(self.program.classes.len() as u32);
        self.boxes.insert(id, class);
        let object = self.object_class();
        let hash_code = FuncId(self.checked.defs[0].vtable[1].0);
        let equals = FuncId(self.checked.defs[0].vtable[2].0);
        self.program.classes.push(ClassDef {
            name: self.program.structs[id.0 as usize].name.clone(),
            parent: Some(object),
            fields: vec![FieldDef {
                name: "value".to_string(),
                ty: Type::Struct(id),
            }],
            vtable: Vec::new(),
            itables: Vec::new(),
            is_abstract: false,
        });
        let to_string = self.generated(Generated::BoxToString(id));
        let mut itables = self.ir_itables(def, struct_ty);
        let methods = self.checked.defs[def.0 as usize].itables.clone();
        for ((_, slots), (_, sema_slots)) in itables.iter_mut().zip(methods) {
            for (slot, sema) in slots.iter_mut().zip(sema_slots) {
                // Struct methods take the struct; interface `default` methods take the box.
                let (Some(func), Some(sema)) = (*slot, sema) else {
                    continue;
                };
                if self.checked.functions[sema.0 as usize].owner == Some(def) {
                    *slot = Some(self.generated(Generated::BoxMethod(id, func.0)));
                }
            }
        }
        let out = &mut self.program.classes[class.0 as usize];
        out.vtable = vec![Some(to_string), Some(hash_code), Some(equals)];
        out.itables = itables;
        class
    }

    fn string(&mut self, text: &str) -> LocalId {
        self.constant(Type::Str, Const::Str(text.to_string()))
    }

    fn concat(&mut self, lhs: LocalId, rhs: LocalId) -> LocalId {
        let dst = self.temp(Type::Str);
        self.fb.emit(Inst::Concat { dst, lhs, rhs });
        dst
    }

    fn generate(&mut self, which: Generated, id: FuncId) {
        self.begin_function();
        let params: Vec<LocalId> = self.program.functions[id.0 as usize]
            .locals
            .iter()
            .map(|l| self.fb.local(l.ty, None))
            .collect();
        match which {
            Generated::StructToString(s) => {
                // `Name { a: 1, b: 2 }`, or `Name {}` without fields (Specification §13.2).
                let def = self.program.structs[s.0 as usize].clone();
                let mut text = self.string(&format!(
                    "{} {{{}",
                    def.name,
                    if def.fields.is_empty() { "" } else { " " }
                ));
                for (index, field) in def.fields.iter().enumerate() {
                    let separator = if index == 0 { "" } else { ", " };
                    let label = self.string(&format!("{separator}{}: ", field.name));
                    text = self.concat(text, label);
                    let value = self.temp(field.ty);
                    self.fb.emit(Inst::Field {
                        dst: value,
                        src: params[0],
                        field: index as u32,
                    });
                    let value = self.stringify(value);
                    text = self.concat(text, value);
                }
                let end = self.string(if def.fields.is_empty() { "}" } else { " }" });
                let text = self.concat(text, end);
                self.fb.terminate(Terminator::Return(Some(text)));
            }
            Generated::StructEq(s) => {
                let fields: Vec<Type> = self.program.structs[s.0 as usize]
                    .fields
                    .iter()
                    .map(|f| f.ty)
                    .collect();
                let different = self.fb.block();
                for (index, ty) in fields.into_iter().enumerate() {
                    let [a, b] = [params[0], params[1]].map(|src| {
                        let dst = self.temp(ty);
                        self.fb.emit(Inst::Field {
                            dst,
                            src,
                            field: index as u32,
                        });
                        dst
                    });
                    let equal = self.operate(ast::BinaryOp::Eq, a, b, Type::Bool);
                    let next = self.fb.block();
                    self.fb.terminate(Terminator::Branch {
                        cond: equal,
                        then: next,
                        otherwise: different,
                    });
                    self.fb.switch_to(next);
                }
                let yes = self.constant(Type::Bool, Const::Bool(true));
                self.fb.terminate(Terminator::Return(Some(yes)));
                self.fb.switch_to(different);
                let no = self.constant(Type::Bool, Const::Bool(false));
                self.fb.terminate(Terminator::Return(Some(no)));
            }
            Generated::StructHash(s) => {
                // 31 * hash + each field's hash, wrapping, starting at 17.
                let fields: Vec<Type> = self.program.structs[s.0 as usize]
                    .fields
                    .iter()
                    .map(|f| f.ty)
                    .collect();
                let hash = self.fb.local(Type::I32, None);
                let start = self.constant(Type::I32, Const::Int(17));
                self.fb.emit(Inst::Copy {
                    dst: hash,
                    src: start,
                });
                for (index, ty) in fields.into_iter().enumerate() {
                    let field = self.temp(ty);
                    self.fb.emit(Inst::Field {
                        dst: field,
                        src: params[0],
                        field: index as u32,
                    });
                    let field_hash = self.hash_value(field);
                    let factor = self.constant(Type::I32, Const::Int(31));
                    let scaled = self.temp(Type::I32);
                    self.fb.emit(Inst::Binary {
                        dst: scaled,
                        op: BinOp::Mul,
                        lhs: hash,
                        rhs: factor,
                        overflow: Overflow::Wrap,
                    });
                    self.fb.emit(Inst::Binary {
                        dst: hash,
                        op: BinOp::Add,
                        lhs: scaled,
                        rhs: field_hash,
                        overflow: Overflow::Wrap,
                    });
                }
                self.fb.terminate(Terminator::Return(Some(hash)));
            }
            Generated::ArrayToString(a) => {
                // `[a, b, c]`, each element with its own `toString()`.
                let text = self.fb.local(Type::Str, None);
                let open = self.string("[");
                self.fb.emit(Inst::Copy {
                    dst: text,
                    src: open,
                });
                let array = params[0];
                let element_ty = self.program.element(a);
                self.for_each_index(array, |lowerer, index| {
                    let zero = lowerer.constant(Type::I32, Const::Int(0));
                    let first = lowerer.temp(Type::Bool);
                    lowerer.fb.emit(Inst::Binary {
                        dst: first,
                        op: BinOp::Eq,
                        lhs: index,
                        rhs: zero,
                        overflow: Overflow::Wrap,
                    });
                    let (separate, join) = (lowerer.fb.block(), lowerer.fb.block());
                    lowerer.fb.terminate(Terminator::Branch {
                        cond: first,
                        then: join,
                        otherwise: separate,
                    });
                    lowerer.fb.switch_to(separate);
                    let comma = lowerer.string(", ");
                    let joined = lowerer.concat(text, comma);
                    lowerer.fb.emit(Inst::Copy {
                        dst: text,
                        src: joined,
                    });
                    lowerer.goto(join);
                    lowerer.fb.switch_to(join);
                    let element = lowerer.temp(element_ty);
                    lowerer.fb.emit(Inst::ArrayGet {
                        dst: element,
                        array,
                        index,
                    });
                    let element = lowerer.stringify(element);
                    let joined = lowerer.concat(text, element);
                    lowerer.fb.emit(Inst::Copy {
                        dst: text,
                        src: joined,
                    });
                });
                let close = self.string("]");
                let result = self.concat(text, close);
                self.fb.terminate(Terminator::Return(Some(result)));
            }
            Generated::BoxToString(s) => {
                let class = self.box_class(s);
                let value = self.temp(Type::Struct(s));
                self.fb.emit(Inst::GetField {
                    dst: value,
                    object: params[0],
                    class,
                    field: 0,
                });
                let text = self.stringify(value);
                self.fb.terminate(Terminator::Return(Some(text)));
            }
            Generated::BoxMethod(s, f) => {
                let class = self.box_class(s);
                let value = self.temp(Type::Struct(s));
                self.fb.emit(Inst::GetField {
                    dst: value,
                    object: params[0],
                    class,
                    field: 0,
                });
                let mut args = params.clone();
                args[0] = value;
                let ret = self.program.functions[id.0 as usize].ret;
                let dst = (ret != Type::Void).then(|| self.temp(ret));
                self.fb.emit(Inst::Call {
                    dst,
                    func: FuncId(f),
                    args,
                });
                self.fb.terminate(Terminator::Return(dst));
            }
            Generated::EnumName(e) => {
                let constants = self.program.enums[e.0 as usize].constants.clone();
                for (ordinal, constant) in constants.iter().enumerate() {
                    let value = self.constant(Type::Enum(e), Const::Int(ordinal as i128));
                    let matches = self.temp(Type::Bool);
                    self.fb.emit(Inst::Binary {
                        dst: matches,
                        op: BinOp::Eq,
                        lhs: params[0],
                        rhs: value,
                        overflow: Overflow::Wrap,
                    });
                    let (found, next) = (self.fb.block(), self.fb.block());
                    self.fb.terminate(Terminator::Branch {
                        cond: matches,
                        then: found,
                        otherwise: next,
                    });
                    self.fb.switch_to(found);
                    let name = self.string(constant);
                    self.fb.terminate(Terminator::Return(Some(name)));
                    self.fb.switch_to(next);
                }
                self.fb.terminate(Terminator::Unreachable);
            }
        }
        let (locals, blocks) = std::mem::take(&mut self.fb).finish(Terminator::Unreachable);
        let out = &mut self.program.functions[id.0 as usize];
        out.params = params;
        out.locals = locals;
        out.blocks = blocks;
    }
}

/// Where a declaration starts: names in different files can share offsets.
fn at(span: Span) -> (FileId, u32) {
    (span.file, span.start)
}

/// A type-checker constant as the initial value of a global of type `ty`.
fn const_for(constant: &SemaConst, ty: Type) -> Option<Const> {
    Some(match constant {
        SemaConst::Int(v) if ty.is_float() => Const::Float(*v as f64),
        SemaConst::Int(v) if ty.is_int() => Const::Int(*v),
        SemaConst::Bool(b) => Const::Bool(*b),
        SemaConst::Char(c) => Const::Char(*c),
        SemaConst::Str(s) => Const::Str(s.clone()),
        SemaConst::Int(_) => return None,
    })
}

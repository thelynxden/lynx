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
    BuiltinMethod, Checked, DefId, DefKind, FnId, FnKind, Intrinsic, Resolution,
    consts::Const as SemaConst,
    types::{Ty, TyKind},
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

/// Lowers a module that type-checked without errors.
pub fn lower(
    module: &ast::Module,
    checked: &Checked,
    options: LowerOptions,
) -> Result<Program, Vec<Diagnostic>> {
    let mut lowerer = Lowerer {
        ast: &module.ast,
        checked,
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
        Ok(crate::prune::prune(program))
    } else {
        Err(lowerer.diagnostics)
    }
}

/// Builds one function's blocks.
#[derive(Default)]
struct FnBuilder {
    locals: Vec<LocalDecl>,
    blocks: Vec<(Vec<Inst>, Option<Terminator>)>,
    current: usize,
}

impl FnBuilder {
    fn local(&mut self, ty: Type, name: Option<String>) -> LocalId {
        self.locals.push(LocalDecl { ty, name });
        LocalId(self.locals.len() as u32 - 1)
    }

    fn block(&mut self) -> BlockId {
        self.blocks.push((Vec::new(), None));
        BlockId(self.blocks.len() as u32 - 1)
    }

    fn switch_to(&mut self, block: BlockId) {
        self.current = block.0 as usize;
    }

    fn emit(&mut self, inst: Inst) {
        self.blocks[self.current].0.push(inst);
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
            .enumerate()
            .map(|(i, (insts, terminator))| Block {
                insts,
                terminator: terminator.unwrap_or(if i == last {
                    fallthrough.clone()
                } else {
                    Terminator::Unreachable
                }),
            })
            .collect();
        (self.locals, blocks)
    }
}

struct Lowerer<'a> {
    ast: &'a ast::Ast,
    checked: &'a Checked,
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
    /// The type-checker definition of each IR struct.
    struct_defs: Vec<DefId>,
    /// The slot holding `this` in methods and constructors.
    this: Option<LocalId>,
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
}

/// A function the compiler writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Generated {
    /// The default `toString()` of a struct: `Name { field: value, ... }`.
    StructToString(StructId),
    /// Field-by-field `==` of a struct.
    StructEq(StructId),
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
    fn ir_type(&self, ty: Ty) -> Option<Type> {
        match self.checked.types.kind(ty) {
            TyKind::Struct { id, .. } => return Some(Type::Struct(self.ir_struct(DefId(*id)))),
            TyKind::Class { .. } | TyKind::Interface { .. } => return Some(Type::Object),
            TyKind::Enum { id, .. } => return Some(Type::Enum(EnumId(*id))),
            TyKind::Array(_) => return self.array_ids.get(&ty).map(|&id| Type::Array(id)),
            // Nullable objects and arrays use the null pointer; other values get an option.
            TyKind::Nullable(inner) => {
                return match self.option_ids.get(&ty) {
                    Some(&id) => Some(Type::Option(id)),
                    None => self.ir_type(*inner),
                };
            }
            _ => {}
        }
        Some(match self.checked.types.primitive(ty)? {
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

    fn ir_struct(&self, def: DefId) -> StructId {
        match self.def_ir[def.0 as usize] {
            DefIr::Struct(id) => id,
            other => unreachable!("definition {} is not a struct: {other:?}", def.0),
        }
    }

    fn ir_class(&self, def: DefId) -> ClassId {
        match self.def_ir[def.0 as usize] {
            DefIr::Class(id) => id,
            other => unreachable!("definition {} is not a class: {other:?}", def.0),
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

    /// A type-checker method table as IR: abstract methods leave their slot empty.
    fn ir_itables(&self, def: DefId) -> Vec<(InterfaceId, Vec<Option<FuncId>>)> {
        self.checked.defs[def.0 as usize]
            .itables
            .iter()
            .map(|(interface, slots)| {
                let slots = slots
                    .iter()
                    .map(|slot| {
                        slot.filter(|f| !self.checked.functions[f.0 as usize].is_abstract)
                            .map(|f| FuncId(f.0))
                    })
                    .collect();
                (self.ir_interface(*interface), slots)
            })
            .collect()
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

    fn expr_type(&self, id: ExprId) -> Type {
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

    // ===== program ===============================================================

    /// A type's part of a mangled symbol. Struct, class, and enum names get a prefix and
    /// length, so they never look like a primitive's code or run into the next part.
    fn type_code(&self, ty: Ty) -> String {
        let named = |prefix: char, name: &str| format!("{prefix}{}{name}", name.len());
        match self.checked.types.kind(ty) {
            TyKind::Struct { name, .. } => named('S', name),
            TyKind::Class { name, .. } | TyKind::Interface { name, .. } => named('C', name),
            TyKind::Enum { name, .. } => named('E', name),
            TyKind::Array(element) => format!("A{}", self.type_code(*element)),
            TyKind::Nullable(inner) => format!("N{}", self.type_code(*inner)),
            _ => self.ir_type(ty).map_or("void", |t| t.name()).to_string(),
        }
    }

    fn program(&mut self, module: &ast::Module) -> Program {
        let checked = self.checked;
        // Structs and classes get IR numbers of their own.
        for (index, def) in checked.defs.iter().enumerate() {
            self.def_ir.push(match def.kind {
                DefKind::Struct => {
                    self.struct_defs.push(DefId(index as u32));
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
                DefKind::Interface => {
                    self.program.interfaces.push(InterfaceDef {
                        name: def.name.clone(),
                    });
                    DefIr::Interface(InterfaceId(self.program.interfaces.len() as u32 - 1))
                }
            });
        }
        // Array types next (they may hold structs and objects): an element type always comes
        // before its array type.
        for (ty, kind) in checked.types.all() {
            match kind {
                TyKind::Array(element) => {
                    if let Some(element) = self.ir_type(*element) {
                        self.array_ids
                            .insert(ty, ArrayId(self.program.arrays.len() as u32));
                        self.program.arrays.push(element);
                    }
                }
                TyKind::Nullable(inner) => {
                    if let Some(value) = self.ir_type(*inner) {
                        if !matches!(value, Type::Object | Type::Array(_)) {
                            self.option_ids
                                .insert(ty, OptionId(self.program.options.len() as u32));
                            self.program.options.push(value);
                        }
                    }
                }
                _ => {}
            }
        }
        let field_defs = |lowerer: &Self, def: DefId| -> Vec<FieldDef> {
            lowerer.checked.defs[def.0 as usize]
                .fields
                .iter()
                .map(|f| FieldDef {
                    name: f.name.clone(),
                    ty: lowerer.ir_type(f.ty).unwrap_or(Type::Void),
                })
                .collect()
        };
        self.program.structs = self
            .struct_defs
            .iter()
            .map(|&def| StructDef {
                name: checked.defs[def.0 as usize].name.clone(),
                fields: field_defs(self, def),
            })
            .collect();
        for (index, def) in checked.defs.iter().enumerate() {
            let DefIr::Class(class) = self.def_ir[index] else {
                continue;
            };
            let mut chain = Vec::new();
            let mut current = Some(DefId(index as u32));
            while let Some(d) = current {
                chain.push(d);
                current = checked.defs[d.0 as usize].parent;
            }
            let mut fields: Vec<FieldDef> = chain
                .iter()
                .rev()
                .flat_map(|&d| field_defs(self, d))
                .collect();
            // A closure holds what it captures after its own fields.
            for &local in &def.captures {
                let info = &checked.locals[local.0 as usize];
                fields.push(FieldDef {
                    name: info.name.clone(),
                    ty: if self.is_cell(local) {
                        Type::Object
                    } else {
                        self.ir_type(info.ty)
                            .expect("checked local types are supported")
                    },
                });
            }
            let parent = def.parent.map(|p| self.ir_class(p));
            let out = &mut self.program.classes[class.0 as usize];
            out.fields = fields;
            out.parent = parent;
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
        let mut decls: HashMap<(FileId, u32), FnDecl> = HashMap::new();
        for item in &module.items {
            match item {
                ast::Item::Decl {
                    decl: ast::Decl::Function(f),
                    ..
                } => {
                    decls.insert(at(f.name.span), FnDecl::Function(f));
                }
                ast::Item::Decl {
                    decl: ast::Decl::Struct(d) | ast::Decl::Class(d) | ast::Decl::Interface(d),
                    ..
                } => {
                    for member in &d.members {
                        match member {
                            ast::Member::Method(f) => {
                                decls.insert(at(f.name.span), FnDecl::Function(f));
                            }
                            ast::Member::Constructor(c) => {
                                decls.insert(at(c.name.span), FnDecl::Constructor(c));
                            }
                            ast::Member::Field(_) => {}
                        }
                    }
                }
                _ => {}
            }
        }

        // Lambdas and the methods of anonymous classes.
        for &expr in checked.closures.keys() {
            match &self.ast[expr].kind {
                ExprKind::Lambda { params, body } => {
                    decls.insert(at(self.ast[expr].span), FnDecl::Lambda(params, body));
                }
                ExprKind::New {
                    body: Some(members),
                    ..
                } => {
                    for member in members {
                        if let ast::Member::Method(f) = member {
                            decls.insert(at(f.name.span), FnDecl::Function(f));
                        }
                    }
                }
                _ => unreachable!("closures are lambdas and anonymous classes"),
            }
        }

        // Signatures first, so calls can refer to any function.
        let mut bodies = Vec::new();
        for (index, sig) in checked.functions.iter().enumerate() {
            let decl = (!sig.implicit).then(|| decls[&at(sig.span)]);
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
            let codes = codes.join("_");
            let owner_name = owner.map(|o| checked.defs[o.0 as usize].name.clone());
            let symbol = match (sig.kind, &owner_name) {
                (FnKind::Function, _) if native => sig.name.clone(),
                // Closure classes are numbered: `lambda#3`, `Runnable#4`.
                (_, Some(o)) if o.contains('#') => {
                    let number = o.rsplit('#').next().unwrap_or_default();
                    format!("lxc_{number}_{}__{codes}", sig.name)
                }
                (FnKind::Function, _) => format!("lx_{}__{codes}", sig.name),
                // The owner's length keeps these apart from top-level names.
                (FnKind::Constructor, Some(o)) => format!("lx_{}{o}_new__{codes}", o.len()),
                (_, Some(o)) => format!("lx_{}{o}_{}__{codes}", o.len(), sig.name),
                (_, None) => unreachable!("methods have an owner"),
            };
            let name = match (sig.kind, &owner_name) {
                (FnKind::Method | FnKind::Static, Some(o)) => format!("{o}.{}", sig.name),
                (FnKind::Constructor, Some(o)) => format!("{o}.new"),
                _ => sig.name.clone(),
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
                    Type::Struct(self.ir_struct(owner))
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
            self.program.functions.push(Function {
                name,
                symbol,
                params: (0..locals.len() as u32).map(LocalId).collect(),
                ret,
                locals,
                blocks: Vec::new(),
                native,
                is_abstract: sig.is_abstract,
            });
            if (sig.implicit && !sig.is_abstract) || decl.is_some_and(|d| d.has_body()) {
                bodies.push((decl, FnId(index as u32)));
            }
        }
        for (index, def) in checked.defs.iter().enumerate() {
            if let DefIr::Class(class) = self.def_ir[index] {
                self.program.classes[class.0 as usize].vtable = def
                    .vtable
                    .iter()
                    .map(|&f| (!checked.functions[f.0 as usize].is_abstract).then_some(FuncId(f.0)))
                    .collect();
                self.program.classes[class.0 as usize].itables =
                    self.ir_itables(DefId(index as u32));
            }
        }

        self.globals();

        for (decl, id) in bodies {
            if self.diagnostics.is_empty() {
                self.function(decl, id);
            }
        }
        while let Some((generated, id)) = self.pending.pop() {
            self.generate(generated, id);
        }

        // The exception hooks of lynx:core, which is not the program's own file.
        let core_function = |name: &str| {
            checked
                .functions
                .iter()
                .position(|f| f.name == name && f.span.file != module.file)
                .map(|index| FuncId(index as u32))
        };
        self.program.raise = core_function("__raise");
        self.program.uncaught = core_function("__reportUncaught");
        self.program.traces = self.options.overflow_checks;
        self.program.entry = checked
            .functions
            .iter()
            .position(|f| {
                f.name == "main" && f.kind == FnKind::Function && f.span.file == module.file
            })
            .map(|index| Entry {
                func: FuncId(index as u32),
                returns_exit_code: self.program.functions[index].ret == Type::I32,
                takes_args: !self.program.functions[index].params.is_empty(),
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
            let symbol = match global.owner {
                Some(owner) => {
                    let owner = &self.checked.defs[owner.0 as usize].name;
                    let field = global.name.rsplit('.').next().expect("static field name");
                    format!("lx_g_{}{owner}_{field}", owner.len())
                }
                None => format!("lx_g_{}", global.name),
            };
            self.program.globals.push(Global {
                name: global.name.clone(),
                symbol,
                ty,
                init: constant,
            });
        }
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
            });
        }
    }

    /// Resets the per-function state and opens the entry block.
    fn begin_function(&mut self) {
        self.fb = FnBuilder::default();
        self.locals.clear();
        self.loops.clear();
        self.this = None;
        self.constructor = false;
        self.tries.clear();
        self.cells.clear();
        self.fb.block();
    }

    /// Lowers a function's body. `decl` is `None` for the ones the compiler writes:
    /// `Object`'s methods and implicit constructors.
    fn function(&mut self, decl: Option<FnDecl>, id: FnId) {
        self.begin_function();
        let sig = &self.checked.functions[id.0 as usize];
        let owner = sig.owner;
        let class_owner = owner.filter(|&o| self.is_class(o));
        // The body's builder recreates the parameter slots as its first locals.
        let declared: Vec<LocalDecl> = self.program.functions[id.0 as usize].locals.clone();
        let params: Vec<LocalId> = declared
            .iter()
            .map(|l| self.fb.local(l.ty, l.name.clone()))
            .collect();
        let takes_this = params.len() > sig.params.len();
        if takes_this {
            self.bind_this(sig.this, params[0]);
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
                let class = self.ir_class(owner);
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
            self.this = self.checked.defs[owner.0 as usize]
                .captures
                .iter()
                .find(|&&l| self.checked.locals[l.0 as usize].name == "this")
                .map(|l| self.locals[l]);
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
                let slot = self.fb.local(
                    Type::Struct(self.ir_struct(owner)),
                    Some("this".to_string()),
                );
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
                let ret = self.program.functions[id.0 as usize].ret;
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
        let ret = self.program.functions[id.0 as usize].ret;
        let fallthrough = if self.constructor {
            Terminator::Return(self.this)
        } else if ret == Type::Void {
            Terminator::Return(None)
        } else {
            // The type checker proved every path returns.
            Terminator::Unreachable
        };
        let (locals, blocks) = std::mem::take(&mut self.fb).finish(fallthrough);
        let out = &mut self.program.functions[id.0 as usize];
        out.params = params;
        out.locals = locals;
        out.blocks = blocks;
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
        let constructor = self.checked.defs[parent.0 as usize]
            .constructors
            .iter()
            .copied()
            .find(|&c| self.checked.functions[c.0 as usize].params.is_empty())
            .expect("checked: the superclass has a constructor without parameters");
        let this = self.this.expect("constructors have `this`");
        self.fb.emit(Inst::Call {
            dst: None,
            func: FuncId(constructor.0),
            args: vec![this],
        });
    }

    /// Stores each field's initializer, or its type's default, into a new object. Fields of
    /// types without a default are left for the constructor to assign.
    fn field_initializers(&mut self, class: DefId) {
        let base = self.inherited_fields(class);
        let ir_class = self.ir_class(class);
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
        match self.checked.types.kind(ty) {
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
        if matches!(self.checked.types.kind(ty), TyKind::Nullable(_)) {
            let dst = self.temp(ir);
            self.fb.emit(Inst::Null { dst });
            return dst;
        }
        match ir {
            Type::Struct(id) => {
                let def = self.struct_defs[id.0 as usize];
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

    // ===== statements ============================================================

    fn block(&mut self, block: &ast::Block) {
        for &stmt in &block.stmts {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, id: StmtId) {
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
        let object = self.ir_class(DefId(0));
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
        let class = self.ir_class(def);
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

    // ===== expressions ===========================================================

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
        self.expr(id).expect("expression has a value")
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
                });
                return dst;
            }
            Type::Struct(id) => {
                match self.checked.defs[self.struct_defs[id.0 as usize].0 as usize].to_string {
                    Some(declared) => FuncId(declared.0),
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
                let dst = self.temp(self.ir_type(target).expect("nullable type"));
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
                let dst = self.temp(self.expr_type(id));
                self.fb.emit(Inst::ArrayGet { dst, array, index });
                dst
            }
            ExprKind::Array(elements) => {
                let values: Vec<LocalId> = elements.iter().map(|&e| self.value(e)).collect();
                self.array_of(self.expr_type(id), values)
            }
            ExprKind::NewArray { len, .. } => {
                let len = self.value(*len);
                let ty = self.expr_type(id);
                let dst = self.temp(ty);
                self.fb.emit(Inst::NewArray { dst, len });
                // Zero is the default of numbers, booleans, and characters; strings and
                // structs get theirs stored.
                let element = self.checked.expr_types[&id];
                let element = match self.checked.types.kind(element) {
                    TyKind::Array(e) => *e,
                    _ => unreachable!("checked: an array"),
                };
                let Type::Array(array_id) = ty else {
                    unreachable!("an array type")
                };
                if matches!(self.program.element(array_id), Type::Str | Type::Struct(_)) {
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
                let dst = self.temp(self.expr_type(id));
                if self.is_class(owner) {
                    let class = self.ir_class(owner);
                    self.fb.emit(Inst::New { dst, class });
                    operands.insert(0, dst);
                    self.fb.emit(Inst::Call {
                        dst: None,
                        func: FuncId(constructor.0),
                        args: operands,
                    });
                } else {
                    self.fb.emit(Inst::Call {
                        dst: Some(dst),
                        func: FuncId(constructor.0),
                        args: operands,
                    });
                }
                dst
            }
            ExprKind::Switch(switch) => {
                let result = self.temp(self.expr_type(id));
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
        let info = &self.checked.defs[self.struct_defs[s.0 as usize].0 as usize];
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
        for (index, init, field_ty) in missing {
            values[index] = Some(match init {
                Some(init) => self.value(init),
                None => self.default_of(field_ty),
            });
        }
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
                let src = match &self.ast[place].kind {
                    ExprKind::Member { object, .. } => self.object_value(*object),
                    _ => self.this.expect("checked: fields by name need `this`"),
                };
                if self.is_class(owner) {
                    let class = self.ir_class(owner);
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
                let ty = self.program.structs[self.ir_struct(owner).0 as usize].fields
                    [field as usize]
                    .ty;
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
                let object = match &self.ast[place].kind {
                    ExprKind::Member { object, .. } => self.value(*object),
                    _ => self.this.expect("checked: fields by name need `this`"),
                };
                let class = self.ir_class(owner);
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
            ast::UnaryOp::Await => unreachable!("rejected by the type checker"),
        };
        let src = self.value(operand);
        let dst = self.temp(self.expr_type(id));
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
                    class: self.ir_class(owner),
                    field: self.inherited_fields(owner) + field,
                },
                Resolution::Field(owner, field) => {
                    let ty = self.program.structs[self.ir_struct(owner).0 as usize].fields
                        [field as usize]
                        .ty;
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
        self.fb.emit(Inst::NewArray { dst, len });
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
                // Class constructors return nothing: they initialize an object.
                let ret = self.program.functions[function.0 as usize].ret;
                let dst = (ret != Type::Void).then(|| self.temp(ret));
                match (interface, virtual_slot) {
                    (Some(interface), Some(slot)) => self.fb.emit(Inst::CallInterface {
                        dst,
                        interface,
                        slot,
                        args,
                    }),
                    (None, Some(slot)) => self.fb.emit(Inst::CallVirtual { dst, slot, args }),
                    (_, None) => self.fb.emit(Inst::Call {
                        dst,
                        func: FuncId(function.0),
                        args,
                    }),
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

    // ===== generated functions ===================================================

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
        });
        self.generated.insert(which, id);
        self.pending.push((which, id));
        id
    }

    /// The runtime test for a type, and the struct to unbox for a struct type (whose values
    /// are boxes when they are seen as objects).
    fn type_test(&mut self, target: Ty) -> (TypeTest, Option<StructId>) {
        match self.checked.types.kind(target) {
            TyKind::Class { id, .. } => (TypeTest::Class(self.ir_class(DefId(*id))), None),
            TyKind::Interface { id, .. } => {
                (TypeTest::Interface(self.ir_interface(DefId(*id))), None)
            }
            TyKind::Struct { id, .. } => {
                let s = self.ir_struct(DefId(*id));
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
        let def = self.struct_defs[id.0 as usize];
        let class = ClassId(self.program.classes.len() as u32);
        self.boxes.insert(id, class);
        let object = self.ir_class(DefId(0));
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
        let mut itables = self.ir_itables(def);
        for (_, slots) in &mut itables {
            for slot in slots.iter_mut().flatten() {
                // Struct methods take the struct; interface `default` methods take the box.
                let owner = self.checked.functions[slot.0 as usize].owner;
                if owner == Some(def) {
                    *slot = self.generated(Generated::BoxMethod(id, slot.0));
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

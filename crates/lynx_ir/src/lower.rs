//! Lowering from the type-checked syntax tree to IR (docs/TASKS.md T4.3, T4.4, Phase 7).
//!
//! Relies on the type checker's results: expression types, implicit conversions, and name
//! resolutions. Only error-free modules are lowered.
//!
//! Struct `==` and `toString()` and enum `name()` become generated IR functions, created the
//! first time they are used, so every backend gets them for free.

use std::collections::HashMap;

use lynx_diagnostics::{Diagnostic, Span, codes};
use lynx_sema::{
    BuiltinMethod, Checked, FnId, FnKind, Intrinsic, Resolution,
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
            .map(|(i, local)| (local.span.start, lynx_sema::LocalId(i as u32)))
            .collect(),
        fb: FnBuilder::default(),
        locals: HashMap::new(),
        loops: Vec::new(),
        program: Program::default(),
        this: None,
        constructor: false,
        generated: HashMap::new(),
        pending: Vec::new(),
    };
    let program = lowerer.program(module);
    if lowerer.diagnostics.is_empty() {
        Ok(program)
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
    local_by_span: HashMap<u32, lynx_sema::LocalId>,
    fb: FnBuilder,
    /// IR slots of the current function's Lynx variables.
    locals: HashMap<lynx_sema::LocalId, LocalId>,
    /// (break target, continue target) of the enclosing loops and switch statements;
    /// switches have no continue target of their own.
    loops: Vec<(BlockId, Option<BlockId>)>,
    program: Program,
    /// The slot holding `this` in methods and constructors.
    this: Option<LocalId>,
    /// Lowering a constructor, whose `return` returns `this`.
    constructor: bool,
    generated: HashMap<Generated, FuncId>,
    /// Generated functions whose bodies are not built yet.
    pending: Vec<(Generated, FuncId)>,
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
}

/// The declaration behind a type-checker function.
#[derive(Clone, Copy)]
enum FnDecl<'a> {
    Function(&'a ast::Function),
    Constructor(&'a ast::Constructor),
}

impl<'a> FnDecl<'a> {
    fn params(self) -> &'a [ast::Param] {
        match self {
            FnDecl::Function(f) => &f.params,
            FnDecl::Constructor(c) => &c.params,
        }
    }

    fn body(self) -> Option<&'a ast::Block> {
        match self {
            FnDecl::Function(f) => f.body.as_ref(),
            FnDecl::Constructor(c) => Some(&c.body),
        }
    }
}

impl Lowerer<'_> {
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
            TyKind::Struct { id, .. } => return Some(Type::Struct(StructId(*id))),
            TyKind::Enum { id, .. } => return Some(Type::Enum(EnumId(*id))),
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

    /// A type's part of a mangled symbol. Struct and enum names get a prefix and length, so
    /// they never look like a primitive's code or run into the next part.
    fn type_code(&self, ty: Type) -> String {
        match ty {
            Type::Struct(id) => {
                let name = &self.program.structs[id.0 as usize].name;
                format!("S{}{name}", name.len())
            }
            Type::Enum(id) => {
                let name = &self.program.enums[id.0 as usize].name;
                format!("E{}{name}", name.len())
            }
            other => other.name().to_string(),
        }
    }

    fn program(&mut self, module: &ast::Module) -> Program {
        let checked = self.checked;
        self.program.structs = checked
            .structs
            .iter()
            .map(|s| StructDef {
                name: s.name.clone(),
                fields: s
                    .fields
                    .iter()
                    .map(|f| FieldDef {
                        name: f.name.clone(),
                        ty: self.ir_type(f.ty).unwrap_or(Type::Void),
                    })
                    .collect(),
            })
            .collect();
        self.program.enums = checked
            .enums
            .iter()
            .map(|e| EnumDef {
                name: e.name.clone(),
                constants: e.constants.clone(),
            })
            .collect();

        // Declarations by the start of their name, which the type checker recorded.
        let mut decls: HashMap<u32, FnDecl> = HashMap::new();
        for item in &module.items {
            match item {
                ast::Item::Decl {
                    decl: ast::Decl::Function(f),
                    ..
                } => {
                    decls.insert(f.name.span.start, FnDecl::Function(f));
                }
                ast::Item::Decl {
                    decl: ast::Decl::Struct(d),
                    ..
                } => {
                    for member in &d.members {
                        match member {
                            ast::Member::Method(f) => {
                                decls.insert(f.name.span.start, FnDecl::Function(f));
                            }
                            ast::Member::Constructor(c) => {
                                decls.insert(c.name.span.start, FnDecl::Constructor(c));
                            }
                            ast::Member::Field(_) => {}
                        }
                    }
                }
                _ => {}
            }
        }

        // Signatures first, so calls can refer to any function.
        let mut bodies = Vec::new();
        for (index, sig) in checked.functions.iter().enumerate() {
            let decl = decls[&sig.span.start];
            let mut param_types = Vec::new();
            for (param, &ty) in decl.params().iter().zip(&sig.params) {
                match self.ir_type(ty) {
                    Some(t) => param_types.push(t),
                    None => {
                        let what = if sig.name == "main" {
                            "`main(string[] args)`"
                        } else {
                            "array parameters"
                        };
                        self.unsupported(param.span, what, "Phase 9");
                        param_types.push(Type::Void);
                    }
                }
            }
            let ret = self.ir_type(sig.ret).unwrap_or(Type::Void);
            let native =
                matches!(decl, FnDecl::Function(f) if f.modifiers.has(ast::Modifier::Native));
            let codes: Vec<String> = param_types.iter().map(|&t| self.type_code(t)).collect();
            let codes = codes.join("_");
            let owner = sig
                .owner
                .map(|o| self.program.structs[o.0 as usize].name.clone());
            let symbol = match (sig.kind, &owner) {
                (FnKind::Function, _) if native => sig.name.clone(),
                (FnKind::Function, _) => format!("lx_{}__{codes}", sig.name),
                // The owner's length keeps these apart from top-level names.
                (FnKind::Constructor, Some(o)) => format!("lx_{}{o}_new__{codes}", o.len()),
                (_, Some(o)) => format!("lx_{}{o}_{}__{codes}", o.len(), sig.name),
                (_, None) => unreachable!("methods have an owner"),
            };
            let name = match (sig.kind, &owner) {
                (FnKind::Method | FnKind::Static, Some(o)) => format!("{o}.{}", sig.name),
                (FnKind::Constructor, Some(o)) => format!("{o}.new"),
                _ => sig.name.clone(),
            };
            // Every function gets its parameter slots here, including `native` functions,
            // which have no body to lower. Bodies recreate the same slots first.
            let mut locals = Vec::new();
            if sig.kind == FnKind::Method {
                let owner = sig.owner.expect("methods have an owner");
                locals.push(LocalDecl {
                    ty: Type::Struct(StructId(owner.0)),
                    name: Some("this".to_string()),
                });
            }
            locals.extend(
                decl.params()
                    .iter()
                    .zip(&param_types)
                    .map(|(param, &ty)| LocalDecl {
                        ty,
                        name: Some(param.name.name.clone()),
                    }),
            );
            self.program.functions.push(Function {
                name,
                symbol,
                params: (0..locals.len() as u32).map(LocalId).collect(),
                ret,
                locals,
                blocks: Vec::new(),
                native,
            });
            if decl.body().is_some() {
                bodies.push((decl, FnId(index as u32)));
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

        self.program.entry = checked
            .functions
            .iter()
            .position(|f| f.name == "main" && f.kind == FnKind::Function)
            .map(|index| Entry {
                func: FuncId(index as u32),
                returns_exit_code: self.program.functions[index].ret == Type::I32,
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
                    let owner = &self.checked.structs[owner.0 as usize].name;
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
        self.fb.block();
    }

    fn function(&mut self, decl: FnDecl, id: FnId) {
        self.begin_function();
        let sig = &self.checked.functions[id.0 as usize];
        let owner = sig.owner.map(|o| StructId(o.0));
        // The body's builder recreates the parameter slots as its first locals.
        let mut params = Vec::new();
        if sig.kind == FnKind::Method {
            let slot = self.fb.local(
                Type::Struct(owner.expect("methods have an owner")),
                Some("this".to_string()),
            );
            params.push(slot);
            self.bind_this(sig.this, slot);
        }
        for (param, &ty) in decl.params().iter().zip(&sig.params) {
            let ty = self
                .ir_type(ty)
                .expect("parameter types were checked above");
            let slot = self.fb.local(ty, Some(param.name.name.clone()));
            params.push(slot);
            let sema_local = self.local_by_span[&param.name.span.start];
            self.locals.insert(sema_local, slot);
        }
        if sig.kind == FnKind::Constructor {
            // `this` starts with every field's initializer or default value.
            let owner = owner.expect("constructors have an owner");
            let slot = self.fb.local(Type::Struct(owner), Some("this".to_string()));
            let initial = self.default_of(sig.ret);
            self.fb.emit(Inst::Copy {
                dst: slot,
                src: initial,
            });
            self.bind_this(sig.this, slot);
            self.constructor = true;
        }
        let body = decl.body().expect("functions with bodies");
        self.block(body);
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
        match ir {
            Type::Struct(id) => {
                let fields: Vec<(Option<ExprId>, Ty)> = self.checked.structs[id.0 as usize]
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
            Type::Void => unreachable!("no void values"),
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
                self.fb.terminate(Terminator::Return(value));
            }
            StmtKind::Break => {
                let (exit, _) = *self.loops.last().expect("checked: inside a loop");
                self.fb.terminate(Terminator::Goto(exit));
            }
            StmtKind::Continue => {
                let next = self
                    .loops
                    .iter()
                    .rev()
                    .find_map(|&(_, next)| next)
                    .expect("checked: inside a loop");
                self.fb.terminate(Terminator::Goto(next));
            }
            StmtKind::Switch(switch) => {
                self.switch(switch, None);
            }
            StmtKind::Expr(expr) => {
                self.expr(*expr);
            }
            StmtKind::Empty => {}
            StmtKind::ForEach { .. } | StmtKind::Try(_) | StmtKind::Throw(_) | StmtKind::Error => {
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
        let sema_local = self.local_by_span[&decl.name.span.start];
        let ty = self.checked.locals[sema_local.0 as usize].ty;
        let ty = self.ir_type(ty).expect("checked local types are supported");
        let slot = self.fb.local(ty, Some(decl.name.name.clone()));
        self.locals.insert(sema_local, slot);
        if let Some(init) = decl.init {
            let value = self.value(init);
            self.fb.emit(Inst::Copy {
                dst: slot,
                src: value,
            });
        }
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
        if self.fb.locals[value.0 as usize].ty == to {
            return value;
        }
        let dst = self.temp(to);
        self.fb.emit(Inst::Convert { dst, src: value });
        dst
    }

    /// A value's `toString()` text. Structs use their declared `toString()` or the
    /// generated one; enums use their constant's name.
    fn stringify(&mut self, value: LocalId) -> LocalId {
        let func = match self.fb.locals[value.0 as usize].ty {
            Type::Str => return value,
            Type::Struct(id) => match self.checked.structs[id.0 as usize].to_string {
                Some(declared) => FuncId(declared.0),
                None => self.generated(Generated::StructToString(id)),
            },
            Type::Enum(id) => self.generated(Generated::EnumName(id)),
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
            ExprKind::Name { .. } => self.read(id),
            ExprKind::Unary { op, operand } => self.unary(*op, *operand, id)?,
            ExprKind::Postfix { op, operand } => {
                let old = self.read(*operand);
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
                self.write(*operand, new);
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
                self.convert(value, to)
            }
            ExprKind::Call { callee, args } => return self.call(*callee, args),
            ExprKind::This => self.read(id),
            ExprKind::Member { .. } => self.read(id),
            ExprKind::Struct { fields, .. } => self.struct_literal(id, fields),
            ExprKind::New { args, .. } => {
                let Resolution::Function(constructor) = self.checked.resolutions[&id] else {
                    unreachable!("checked: `new` calls a constructor")
                };
                let args: Vec<LocalId> = args.iter().map(|&arg| self.value(arg)).collect();
                let dst = self.temp(self.expr_type(id));
                self.fb.emit(Inst::Call {
                    dst: Some(dst),
                    func: FuncId(constructor.0),
                    args,
                });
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
        let info = &self.checked.structs[s.0 as usize];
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
        let scrutinee = self.value(switch.scrutinee);
        let ty = self.fb.locals[scrutinee.0 as usize].ty;
        let exit = self.fb.block();
        let mut default = None;
        for arm in &switch.arms {
            if arm.patterns.is_empty() {
                default = Some(arm);
                continue;
            }
            let body = self.fb.block();
            for pattern in &arm.patterns {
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
                    ExprKind::Member { object, .. } => self.value(*object),
                    _ => self.this.expect("checked: fields by name need `this`"),
                };
                let ty = self.program.structs[owner.0 as usize].fields[field as usize].ty;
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
                self.fb.emit(Inst::Copy {
                    dst: slot,
                    src: value,
                });
            }
            Resolution::Global(global) => self.fb.emit(Inst::StoreGlobal {
                global: GlobalId(global.0),
                src: value,
            }),
            Resolution::Field(_, field) => match &self.ast[place].kind {
                ExprKind::Member { object, .. } => self.write_field(*object, field, value),
                _ => self.fb.emit(Inst::SetField {
                    dst: self.this.expect("checked: fields by name need `this`"),
                    field,
                    src: value,
                }),
            },
            Resolution::EnumConstant(..)
            | Resolution::Function(_)
            | Resolution::Intrinsic(_)
            | Resolution::Method(_) => {
                unreachable!("checked assignment target")
            }
        }
    }

    /// `object.field = value`. A struct is a value, so the change goes into the variable that
    /// holds it: directly for a variable or `this`, and otherwise by reading the containing
    /// struct, changing the copy, and writing it back (`a.b.c = 1`).
    fn write_field(&mut self, object: ExprId, field: u32, value: LocalId) {
        let slot = match &self.ast[object].kind {
            ExprKind::This => self.this,
            ExprKind::Name { .. } => match self.checked.resolutions[&object] {
                Resolution::Local(local) => Some(self.locals[&local]),
                _ => None,
            },
            _ => None,
        };
        if let Some(slot) = slot {
            self.fb.emit(Inst::SetField {
                dst: slot,
                field,
                src: value,
            });
            return;
        }
        let copy = self.read(object);
        self.fb.emit(Inst::SetField {
            dst: copy,
            field,
            src: value,
        });
        self.write(object, copy);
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
                let old = self.read(operand);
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
                self.write(operand, new);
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
        let result = if op == A::Assign {
            self.value(value)
        } else {
            let old = self.read(target);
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
                A::Assign | A::Coalesce => unreachable!("handled above or rejected"),
            };
            self.operate(bin, old, right, ty)
        };
        self.write(target, result);
        result
    }

    fn call(&mut self, callee: ExprId, args: &[ExprId]) -> Option<LocalId> {
        match self.checked.resolutions[&callee] {
            Resolution::Intrinsic(intrinsic) => {
                let src = args.first().map(|&arg| {
                    let value = self.value(arg);
                    self.stringify(value)
                });
                self.fb.emit(Inst::Print {
                    src,
                    newline: intrinsic == Intrinsic::Println,
                });
                None
            }
            Resolution::Function(function) => {
                let mut operands = Vec::new();
                if self.checked.functions[function.0 as usize].kind == FnKind::Method {
                    let receiver = match &self.ast[callee].kind {
                        ExprKind::Member { object, .. } => self.value(*object),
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
                let ret = self
                    .ir_type(self.checked.functions[function.0 as usize].ret)
                    .unwrap_or(Type::Void);
                let dst = (ret != Type::Void).then(|| self.temp(ret));
                self.fb.emit(Inst::Call {
                    dst,
                    func: FuncId(function.0),
                    args,
                });
                dst
            }
            Resolution::Method(method) => {
                let ExprKind::Member { object, .. } = &self.ast[callee].kind else {
                    unreachable!("methods are called through member expressions")
                };
                let receiver = self.value(*object);
                let op = match method {
                    BuiltinMethod::ToString | BuiltinMethod::Name => {
                        return Some(self.stringify(receiver));
                    }
                    BuiltinMethod::Ordinal => return Some(self.convert(receiver, Type::I32)),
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
        });
        self.generated.insert(which, id);
        self.pending.push((which, id));
        id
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

//! Lowering from the type-checked syntax tree to IR (docs/TASKS.md T4.3, T4.4).
//!
//! Relies on the type checker's results: expression types, implicit conversions, and name
//! resolutions. Only error-free modules are lowered.

use std::collections::HashMap;

use lynx_diagnostics::{Diagnostic, Span, codes};
use lynx_sema::{
    BuiltinMethod, Checked, FnId, Intrinsic, Resolution, consts::Const as SemaConst, types::Ty,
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
    /// (break target, continue target) of the enclosing loops.
    loops: Vec<(BlockId, BlockId)>,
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

    fn program(&mut self, module: &ast::Module) -> Program {
        let mut program = Program::default();

        // Signatures first, so calls can refer to any function.
        let decls: Vec<&ast::Function> = module
            .items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Decl {
                    decl: ast::Decl::Function(f),
                    ..
                } => Some(f),
                _ => None,
            })
            .collect();
        for (index, sig) in self.checked.functions.iter().enumerate() {
            let decl = decls[index];
            let mut param_types = Vec::new();
            for (param, &ty) in decl.params.iter().zip(&sig.params) {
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
            let native = decl.modifiers.has(ast::Modifier::Native);
            let codes: Vec<&str> = param_types.iter().map(|t| t.name()).collect();
            // Every function gets its parameter slots here, including `native` functions,
            // which have no body to lower. Bodies recreate the same slots first.
            let locals: Vec<LocalDecl> = decl
                .params
                .iter()
                .zip(&param_types)
                .map(|(param, &ty)| LocalDecl {
                    ty,
                    name: Some(param.name.name.clone()),
                })
                .collect();
            program.functions.push(Function {
                name: sig.name.clone(),
                symbol: if native {
                    sig.name.clone()
                } else {
                    format!("lx_{}__{}", sig.name, codes.join("_"))
                },
                params: (0..locals.len() as u32).map(LocalId).collect(),
                ret,
                locals,
                blocks: Vec::new(),
                native,
            });
        }

        program.globals = self.globals(module, &mut program);

        for (index, decl) in decls.iter().enumerate() {
            if decl.body.is_some() && self.diagnostics.is_empty() {
                self.function(decl, FnId(index as u32), &mut program.functions[index]);
            }
        }

        program.entry = self
            .checked
            .functions
            .iter()
            .position(|f| f.name == "main")
            .map(|index| Entry {
                func: FuncId(index as u32),
                returns_exit_code: program.functions[index].ret == Type::I32,
            });
        program
    }

    /// Top-level variables. Constants become static initial values; other initializers run
    /// in a synthetic init function before `main`.
    fn globals(&mut self, module: &ast::Module, program: &mut Program) -> Vec<Global> {
        let mut globals = Vec::new();
        let mut dynamic = Vec::new();
        let decls: Vec<&ast::VarDecl> = module
            .items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Decl {
                    decl: ast::Decl::Variable(v),
                    ..
                } => Some(v),
                _ => None,
            })
            .collect();
        for (index, global) in self.checked.globals.iter().enumerate() {
            let Some(ty) = self.ir_type(global.ty) else {
                self.unsupported(global.span, "top-level variables of this type", "Phase 9");
                continue;
            };
            let constant = global.constant.as_ref().and_then(|c| const_for(c, ty));
            if constant.is_none() {
                if let Some(init) = decls[index].init {
                    dynamic.push((GlobalId(index as u32), init));
                }
            }
            globals.push(Global {
                name: global.name.clone(),
                symbol: format!("lx_g_{}", global.name),
                ty,
                init: constant,
            });
        }
        if !dynamic.is_empty() && self.diagnostics.is_empty() {
            self.fb = FnBuilder::default();
            self.fb.block();
            for (global, init) in dynamic {
                let value = self.value(init);
                self.fb.emit(Inst::StoreGlobal { global, src: value });
            }
            let (locals, blocks) = std::mem::take(&mut self.fb).finish(Terminator::Return(None));
            program.init = Some(FuncId(program.functions.len() as u32));
            program.functions.push(Function {
                name: "<init>".to_string(),
                symbol: "lx__init".to_string(),
                params: Vec::new(),
                ret: Type::Void,
                locals,
                blocks,
                native: false,
            });
        }
        globals
    }

    fn function(&mut self, decl: &ast::Function, id: FnId, out: &mut Function) {
        self.fb = FnBuilder::default();
        self.locals.clear();
        self.loops.clear();
        self.fb.block();
        let sig = &self.checked.functions[id.0 as usize];
        // The body's builder recreates the parameter slots as its first locals.
        out.params.clear();
        for (param, &ty) in decl.params.iter().zip(&sig.params) {
            let ty = self
                .ir_type(ty)
                .expect("parameter types were checked above");
            let slot = self.fb.local(ty, Some(param.name.name.clone()));
            out.params.push(slot);
            let sema_local = self.local_by_span[&param.name.span.start];
            self.locals.insert(sema_local, slot);
        }
        let body = decl.body.as_ref().expect("functions with bodies");
        self.block(body);
        let fallthrough = if out.ret == Type::Void {
            Terminator::Return(None)
        } else {
            // The type checker proved every path returns.
            Terminator::Unreachable
        };
        let (locals, blocks) = std::mem::take(&mut self.fb).finish(fallthrough);
        out.locals = locals;
        out.blocks = blocks;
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
                self.loops.push((exit, head));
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
                self.loops.push((exit, cond_block));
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
                self.loops.push((exit, step));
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
                let value = value.map(|v| self.value(v));
                self.fb.terminate(Terminator::Return(value));
            }
            StmtKind::Break => {
                let (exit, _) = *self.loops.last().expect("checked: inside a loop");
                self.fb.terminate(Terminator::Goto(exit));
            }
            StmtKind::Continue => {
                let (_, next) = *self.loops.last().expect("checked: inside a loop");
                self.fb.terminate(Terminator::Goto(next));
            }
            StmtKind::Expr(expr) => {
                self.expr(*expr);
            }
            StmtKind::Empty => {}
            StmtKind::ForEach { .. }
            | StmtKind::Switch(_)
            | StmtKind::Try(_)
            | StmtKind::Throw(_)
            | StmtKind::Error => unreachable!("rejected by the type checker"),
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

    fn stringify(&mut self, value: LocalId) -> LocalId {
        if self.fb.locals[value.0 as usize].ty == Type::Str {
            return value;
        }
        let dst = self.temp(Type::Str);
        self.fb.emit(Inst::ToString { dst, src: value });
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
            _ => unreachable!("rejected by the type checker"),
        })
    }

    /// Reads a variable into a fresh temporary, so later side effects in the same
    /// expression (`a + (a = 5)`) cannot change a value that was already read.
    fn read(&mut self, name: ExprId) -> LocalId {
        match self.checked.resolutions[&name] {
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
            Resolution::Function(_) | Resolution::Intrinsic(_) | Resolution::Method(_) => {
                unreachable!("functions are not values")
            }
        }
    }

    fn write(&mut self, name: ExprId, value: LocalId) {
        match self.checked.resolutions[&name] {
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
            Resolution::Function(_) | Resolution::Intrinsic(_) | Resolution::Method(_) => {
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
                let args: Vec<LocalId> = args.iter().map(|&arg| self.value(arg)).collect();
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
                    BuiltinMethod::ToString => return Some(self.stringify(receiver)),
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
            Resolution::Local(_) | Resolution::Global(_) => {
                unreachable!("checked: only functions are called")
            }
        }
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

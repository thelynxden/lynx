//! IR validator (T4.2): every operand exists and every instruction is type-consistent.
//! Lowering bugs show up here as messages instead of as broken generated code.

use crate::ir::*;

/// Returns one message per problem; empty when the program is valid.
pub fn validate(program: &Program) -> Vec<String> {
    let mut errors = Vec::new();
    for function in &program.functions {
        let mut v = FnValidator {
            program,
            f: function,
            errors: &mut errors,
        };
        v.function();
    }
    for global in &program.globals {
        if let Some(init) = &global.init {
            if !const_fits(init, global.ty) {
                errors.push(format!(
                    "global {}: initial value does not fit {}",
                    global.name,
                    global.ty.name()
                ));
            }
        }
    }
    if let Some(entry) = &program.entry {
        match program.functions.get(entry.func.0 as usize) {
            Some(main) if main.params.len() != usize::from(entry.takes_args) => {
                errors.push("entry function's parameters do not match takes_args".to_string())
            }
            Some(main) if entry.returns_exit_code != (main.ret == Type::I32) => errors
                .push("entry function's return type does not match returns_exit_code".to_string()),
            Some(_) => {}
            None => errors.push("entry function does not exist".to_string()),
        }
    }
    errors
}

fn const_fits(value: &Const, ty: Type) -> bool {
    match (value, ty) {
        (Const::Int(v), Type::Enum(_)) => (0..=i32::MAX as i128).contains(v),
        (Const::Int(v), _) => ty.int().is_some_and(|(bits, signed)| {
            let (min, max) = if signed {
                (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
            } else {
                (0, (1i128 << bits) - 1)
            };
            (min..=max).contains(v)
        }),
        (Const::Float(_), t) => t.is_float(),
        (Const::Bool(_), Type::Bool)
        | (Const::Char(_), Type::Char)
        | (Const::Str(_), Type::Str) => true,
        _ => false,
    }
}

struct FnValidator<'a> {
    program: &'a Program,
    f: &'a Function,
    errors: &'a mut Vec<String>,
}

impl<'a> FnValidator<'a> {
    fn error(&mut self, message: String) {
        self.errors.push(format!("{}: {message}", self.f.name));
    }

    /// The type of a local, or `None` (reported) when it does not exist.
    fn ty(&mut self, local: LocalId) -> Option<Type> {
        let ty = self.f.locals.get(local.0 as usize).map(|l| l.ty);
        if ty.is_none() {
            self.error(format!("uses undefined local %{}", local.0));
        }
        ty
    }

    fn expect(&mut self, local: LocalId, expected: Type, what: &str) {
        if let Some(actual) = self.ty(local) {
            if actual != expected {
                self.error(format!(
                    "{what}: %{} is {}, expected {}",
                    local.0,
                    self.program.type_name(actual),
                    self.program.type_name(expected)
                ));
            }
        }
    }

    /// The definition of the struct in `local`, or `None` (reported).
    fn struct_def(&mut self, local: LocalId, what: &str) -> Option<&'a StructDef> {
        match self.ty(local)? {
            Type::Struct(id) => {
                let def = self.program.structs.get(id.0 as usize);
                if def.is_none() {
                    self.error(format!("{what}: missing struct {}", id.0));
                }
                def
            }
            other => {
                self.error(format!(
                    "{what}: %{} is {}, not a struct",
                    local.0,
                    other.name()
                ));
                None
            }
        }
    }

    /// Options, objects, and arrays can be null.
    fn nullable(&mut self, local: LocalId, block: usize) {
        if let Some(ty) = self.ty(local) {
            if !matches!(ty, Type::Option(_) | Type::Object | Type::Array(_)) {
                self.error(format!(
                    "bb{block}: %{} is {}, which cannot be null",
                    local.0,
                    ty.name()
                ));
            }
        }
    }

    /// The element type of the array in `local`, or `None` (reported).
    fn array_element(&mut self, local: LocalId, block: usize) -> Option<Type> {
        match self.ty(local)? {
            Type::Array(id) => match self.program.arrays.get(id.0 as usize) {
                Some(&element) => Some(element),
                None => {
                    self.error(format!("bb{block}: missing array type {}", id.0));
                    None
                }
            },
            other => {
                self.error(format!(
                    "bb{block}: %{} is {}, not an array",
                    local.0,
                    other.name()
                ));
                None
            }
        }
    }

    fn type_test(&mut self, test: TypeTest, block: usize) {
        let exists = match test {
            TypeTest::Class(c) => (c.0 as usize) < self.program.classes.len(),
            TypeTest::Interface(i) => (i.0 as usize) < self.program.interfaces.len(),
        };
        if !exists {
            self.error(format!("bb{block}: type test of a missing type"));
        }
    }

    fn object_field(&mut self, class: ClassId, field: u32, block: usize) -> Option<Type> {
        let Some(def) = self.program.classes.get(class.0 as usize) else {
            self.error(format!("bb{block}: missing class {}", class.0));
            return None;
        };
        let ty = def.fields.get(field as usize).map(|f| f.ty);
        if ty.is_none() {
            self.error(format!("bb{block}: {} has no field #{field}", def.name));
        }
        ty
    }

    fn field_type(&mut self, local: LocalId, field: u32, what: &str) -> Option<Type> {
        let def = self.struct_def(local, what)?;
        let ty = def.fields.get(field as usize).map(|f| f.ty);
        if ty.is_none() {
            self.error(format!("{what}: {} has no field #{field}", def.name));
        }
        ty
    }

    fn function(&mut self) {
        for &param in &self.f.params {
            if self.ty(param) == Some(Type::Void) {
                self.error(format!("parameter %{} has type void", param.0));
            }
        }
        if self.f.native || self.f.is_abstract {
            if !self.f.blocks.is_empty() {
                self.error("native or abstract function has a body".to_string());
            }
            return;
        }
        if self.f.blocks.is_empty() {
            self.error("function has no blocks".to_string());
        }
        for (index, block) in self.f.blocks.iter().enumerate() {
            for inst in &block.insts {
                self.inst(index, inst);
            }
            self.terminator(index, &block.terminator);
        }
    }

    fn block_exists(&mut self, from: usize, target: BlockId) {
        if target.0 as usize >= self.f.blocks.len() {
            self.error(format!("bb{from} jumps to missing bb{}", target.0));
        }
    }

    fn terminator(&mut self, index: usize, terminator: &Terminator) {
        match terminator {
            Terminator::Goto(target) => self.block_exists(index, *target),
            Terminator::Branch {
                cond,
                then,
                otherwise,
            } => {
                self.expect(*cond, Type::Bool, "branch condition");
                self.block_exists(index, *then);
                self.block_exists(index, *otherwise);
            }
            Terminator::Return(Some(value)) => {
                let ret = self.f.ret;
                if ret == Type::Void {
                    self.error(format!("bb{index}: void function returns a value"));
                } else {
                    self.expect(*value, ret, "return value");
                }
            }
            Terminator::Return(None) => {
                if self.f.ret != Type::Void {
                    self.error(format!(
                        "bb{index}: returns no value from a {} function",
                        self.f.ret.name()
                    ));
                }
            }
            Terminator::Throw(value) => self.expect(*value, Type::Object, "thrown value"),
            Terminator::Unreachable => {}
        }
    }

    fn inst(&mut self, block: usize, inst: &Inst) {
        match inst {
            Inst::Const { dst, value } => {
                if let Some(ty) = self.ty(*dst) {
                    if !const_fits(value, ty) {
                        self.error(format!(
                            "bb{block}: constant does not fit %{}: {}",
                            dst.0,
                            ty.name()
                        ));
                    }
                }
            }
            Inst::Copy { dst, src } => {
                if let Some(ty) = self.ty(*src) {
                    self.expect(*dst, ty, "copy");
                }
            }
            Inst::Unary { dst, op, src, .. } => {
                let Some(ty) = self.ty(*src) else { return };
                self.expect(*dst, ty, "unary result");
                let ok = match op {
                    UnOp::Neg => ty.is_numeric(),
                    UnOp::Not => ty == Type::Bool,
                    UnOp::BitNot => ty.is_int(),
                };
                if !ok {
                    self.error(format!("bb{block}: unary operator on {}", ty.name()));
                }
            }
            Inst::Binary {
                dst, op, lhs, rhs, ..
            } => {
                let (Some(left), Some(right)) = (self.ty(*lhs), self.ty(*rhs)) else {
                    return;
                };
                match op {
                    BinOp::Shl | BinOp::Shr => {
                        if !left.is_int() || !right.is_int() {
                            self.error(format!(
                                "bb{block}: shift of {} by {}",
                                left.name(),
                                right.name()
                            ));
                        }
                        self.expect(*dst, left, "shift result");
                    }
                    op if op.is_comparison() => {
                        if left != right {
                            self.error(format!(
                                "bb{block}: compares {} with {}",
                                left.name(),
                                right.name()
                            ));
                        }
                        let ordered = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
                        // Structs compare through their generated `==` function.
                        if matches!(left, Type::Void | Type::Struct(_) | Type::Option(_))
                            || (ordered
                                && matches!(
                                    left,
                                    Type::Bool
                                        | Type::Str
                                        | Type::Enum(_)
                                        | Type::Object
                                        | Type::Array(_)
                                ))
                        {
                            self.error(format!(
                                "bb{block}: {} cannot be compared with {}",
                                left.name(),
                                op.name()
                            ));
                        }
                        self.expect(*dst, Type::Bool, "comparison result");
                    }
                    _ => {
                        if left != right {
                            self.error(format!(
                                "bb{block}: {} of {} and {}",
                                op.name(),
                                left.name(),
                                right.name()
                            ));
                        }
                        let bitwise = matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor);
                        let ok = left.is_numeric() && !(bitwise && left.is_float())
                            || (bitwise && left == Type::Bool);
                        if !ok {
                            self.error(format!("bb{block}: {} on {}", op.name(), left.name()));
                        }
                        self.expect(*dst, left, "arithmetic result");
                    }
                }
            }
            Inst::Convert { dst, src } => {
                let (Some(from), Some(to)) = (self.ty(*src), self.ty(*dst)) else {
                    return;
                };
                let ok = (from.is_numeric() && to.is_numeric())
                    || (from == Type::Char && to.is_int())
                    || (from.is_int() && to == Type::Char)
                    || (matches!(from, Type::Enum(_)) && to == Type::I32);
                if !ok {
                    self.error(format!(
                        "bb{block}: cannot convert {} to {}",
                        from.name(),
                        to.name()
                    ));
                }
            }
            Inst::ToString { dst, src } => {
                if let Some(
                    ty @ (Type::Void
                    | Type::Struct(_)
                    | Type::Enum(_)
                    | Type::Object
                    | Type::Array(_)
                    | Type::Option(_)),
                ) = self.ty(*src)
                {
                    self.error(format!("bb{block}: to_string of {}", ty.name()));
                }
                self.expect(*dst, Type::Str, "to_string result");
            }
            Inst::Concat { dst, lhs, rhs } => {
                self.expect(*lhs, Type::Str, "concat operand");
                self.expect(*rhs, Type::Str, "concat operand");
                self.expect(*dst, Type::Str, "concat result");
            }
            Inst::StrOp { dst, op, args } => {
                if args.len() != op.params().len() + 1 {
                    self.error(format!(
                        "bb{block}: str.{} takes {} arguments",
                        op.name(),
                        op.params().len() + 1
                    ));
                    return;
                }
                self.expect(args[0], Type::Str, "string method receiver");
                for (&arg, &ty) in args[1..].iter().zip(op.params()) {
                    self.expect(arg, ty, "string method argument");
                }
                self.expect(*dst, op.result(), "string method result");
            }
            Inst::Print { src, .. } => {
                if let Some(src) = src {
                    self.expect(*src, Type::Str, "print operand");
                }
            }
            Inst::Call { dst, func, args } => {
                let Some(callee) = self.program.functions.get(func.0 as usize) else {
                    self.error(format!("bb{block}: calls missing function {}", func.0));
                    return;
                };
                if args.len() != callee.params.len() {
                    self.error(format!(
                        "bb{block}: {} takes {} arguments, got {}",
                        callee.name,
                        callee.params.len(),
                        args.len()
                    ));
                    return;
                }
                let param_types: Vec<Type> = callee
                    .params
                    .iter()
                    .map(|&p| callee.local_type(p))
                    .collect();
                for (&arg, ty) in args.iter().zip(param_types) {
                    self.expect(arg, ty, "argument");
                }
                match (dst, callee.ret) {
                    (None, Type::Void) => {}
                    (Some(dst), ret) if ret != Type::Void => self.expect(*dst, ret, "call result"),
                    _ => self.error(format!(
                        "bb{block}: call result does not match {} returning {}",
                        callee.name,
                        callee.ret.name()
                    )),
                }
            }
            Inst::Await { .. } => {
                self.error(format!("bb{block}: `await` left after the async lowering"))
            }
            Inst::LoadGlobal { dst, global } | Inst::StoreGlobal { global, src: dst } => {
                match self.program.globals.get(global.0 as usize) {
                    Some(g) => {
                        let ty = g.ty;
                        self.expect(*dst, ty, "global access");
                    }
                    None => self.error(format!("bb{block}: uses missing global {}", global.0)),
                }
            }
            Inst::Struct { dst, fields } => {
                let Some(def) = self.struct_def(*dst, "struct value") else {
                    return;
                };
                if fields.len() != def.fields.len() {
                    self.error(format!(
                        "bb{block}: {} has {} fields, got {}",
                        def.name,
                        def.fields.len(),
                        fields.len()
                    ));
                    return;
                }
                for (&value, field) in fields.iter().zip(&def.fields) {
                    self.expect(value, field.ty, "struct field");
                }
            }
            Inst::Field { dst, src, field } => {
                if let Some(ty) = self.field_type(*src, *field, "field read") {
                    self.expect(*dst, ty, "field read");
                }
            }
            Inst::SetField { dst, field, src } => {
                if let Some(ty) = self.field_type(*dst, *field, "field write") {
                    self.expect(*src, ty, "field write");
                }
            }
            Inst::New { dst, class } => {
                match self.program.classes.get(class.0 as usize) {
                    Some(def) if def.is_abstract => {
                        self.error(format!("bb{block}: new of abstract class {}", def.name))
                    }
                    Some(_) => {}
                    None => self.error(format!("bb{block}: new of missing class {}", class.0)),
                }
                self.expect(*dst, Type::Object, "new object");
            }
            Inst::GetField {
                dst,
                object,
                class,
                field,
            } => {
                self.expect(*object, Type::Object, "object field read");
                if let Some(ty) = self.object_field(*class, *field, block) {
                    self.expect(*dst, ty, "object field read");
                }
            }
            Inst::PutField {
                object,
                class,
                field,
                src,
            } => {
                self.expect(*object, Type::Object, "object field write");
                if let Some(ty) = self.object_field(*class, *field, block) {
                    self.expect(*src, ty, "object field write");
                }
            }
            Inst::CallInterface {
                args, interface, ..
            } => {
                if interface.0 as usize >= self.program.interfaces.len() {
                    self.error(format!(
                        "bb{block}: calls missing interface {}",
                        interface.0
                    ));
                }
                match args.first() {
                    Some(&receiver) => {
                        self.expect(receiver, Type::Object, "interface call receiver")
                    }
                    None => self.error(format!("bb{block}: interface call without a receiver")),
                }
            }
            Inst::CallVirtual { args, .. } => match args.first() {
                Some(&receiver) => self.expect(receiver, Type::Object, "virtual call receiver"),
                None => self.error(format!("bb{block}: virtual call without a receiver")),
            },
            Inst::ObjectToString { dst, object } => {
                self.expect(*object, Type::Object, "object to_string");
                self.expect(*dst, Type::Str, "object to_string");
            }
            Inst::IdentityHash { dst, object } => {
                self.expect(*object, Type::Object, "object hash");
                self.expect(*dst, Type::I32, "object hash");
            }
            Inst::Hash { dst, src } => {
                match self.ty(*src) {
                    Some(ty)
                        if !(ty.is_numeric()
                            || matches!(ty, Type::Bool | Type::Char | Type::Str)) =>
                    {
                        self.error(format!("bb{block}: hash of a {}", ty.name()));
                    }
                    _ => {}
                }
                self.expect(*dst, Type::I32, "hash");
            }
            Inst::StringChars { dst, src } => {
                self.expect(*src, Type::Str, "chars");
                match self.ty(*dst) {
                    Some(Type::Array(id)) if self.program.element(id) == Type::Char => {}
                    _ => self.error(format!(
                        "bb{block}: chars into a value that is not a character[]"
                    )),
                }
            }
            Inst::CheckedBinary {
                dst,
                overflowed,
                op,
                lhs,
                rhs,
            } => {
                if let Some(ty) = self.ty(*lhs) {
                    if !ty.is_int() || !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
                        self.error(format!("bb{block}: checked {op:?} of {}", ty.name()));
                    }
                    self.expect(*rhs, ty, "checked arithmetic");
                    self.expect(*dst, ty, "checked arithmetic");
                }
                self.expect(*overflowed, Type::Bool, "checked arithmetic");
            }
            Inst::InstanceOf { dst, object, test } => {
                self.expect(*object, Type::Object, "type test");
                self.expect(*dst, Type::Bool, "type test");
                self.type_test(*test, block);
            }
            Inst::CheckCast { object, test } => {
                self.expect(*object, Type::Object, "cast");
                self.type_test(*test, block);
            }
            Inst::NewArray { dst, len, .. } => {
                self.array_element(*dst, block);
                self.expect(*len, Type::I32, "array length");
            }
            Inst::ArrayGet { dst, array, index } => {
                if let Some(element) = self.array_element(*array, block) {
                    self.expect(*dst, element, "array element read");
                }
                self.expect(*index, Type::I32, "array index");
            }
            Inst::ArraySet { array, index, src } => {
                if let Some(element) = self.array_element(*array, block) {
                    self.expect(*src, element, "array element write");
                }
                self.expect(*index, Type::I32, "array index");
            }
            Inst::ArrayLength { dst, array } => {
                self.array_element(*array, block);
                self.expect(*dst, Type::I32, "array length");
            }
            Inst::ArrayCopy {
                args: [from, start, to, at, count],
            } => {
                self.array_element(*from, block);
                if let Some(array) = self.ty(*from) {
                    self.expect(*to, array, "array copy");
                }
                for index in [start, at, count] {
                    self.expect(*index, Type::I32, "array copy");
                }
            }
            Inst::Null { dst } => self.nullable(*dst, block),
            Inst::IsNull { dst, src } => {
                self.nullable(*src, block);
                self.expect(*dst, Type::Bool, "null test");
            }
            Inst::CheckNull { src } => self.nullable(*src, block),
            Inst::TryEnter { handler } => self.block_exists(block, *handler),
            Inst::TryExit => {}
            Inst::CatchValue { dst } => self.expect(*dst, Type::Object, "caught exception"),
            Inst::TypeName { dst, object } => {
                self.expect(*object, Type::Object, "type name");
                self.expect(*dst, Type::Str, "type name");
            }
            Inst::StackTrace { dst } => self.expect(*dst, Type::Str, "stack trace"),
            Inst::Wrap { dst, src } => match self.ty(*dst) {
                Some(Type::Option(id)) => {
                    let value = self.program.option_value(id);
                    self.expect(*src, value, "wrap");
                }
                Some(other) => self.error(format!("bb{block}: wrap into {}", other.name())),
                None => {}
            },
            Inst::Unwrap { dst, src } => match self.ty(*src) {
                Some(Type::Option(id)) => {
                    let value = self.program.option_value(id);
                    self.expect(*dst, value, "unwrap");
                }
                Some(ty @ (Type::Object | Type::Array(_))) => self.expect(*dst, ty, "unwrap"),
                Some(other) => self.error(format!("bb{block}: unwrap of {}", other.name())),
                None => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn function(locals: &[Type], insts: Vec<Inst>, terminator: Terminator, ret: Type) -> Program {
        Program {
            functions: vec![Function {
                name: "f".into(),
                symbol: "lx_f__".into(),
                params: Vec::new(),
                ret,
                locals: locals
                    .iter()
                    .map(|&ty| LocalDecl { ty, name: None })
                    .collect(),
                blocks: vec![Block {
                    insts,
                    terminator,
                    spans: Vec::new(),
                }],
                native: false,
                is_abstract: false,
                span: None,
            }],
            ..Program::default()
        }
    }

    fn l(n: u32) -> LocalId {
        LocalId(n)
    }

    #[test]
    fn a_valid_function_has_no_errors() {
        let program = function(
            &[Type::I32, Type::I32, Type::I32],
            vec![
                Inst::Const {
                    dst: l(0),
                    value: Const::Int(2),
                },
                Inst::Const {
                    dst: l(1),
                    value: Const::Int(3),
                },
                Inst::Binary {
                    dst: l(2),
                    op: BinOp::Add,
                    lhs: l(0),
                    rhs: l(1),
                    overflow: Overflow::Trap,
                },
            ],
            Terminator::Return(Some(l(2))),
            Type::I32,
        );
        assert_eq!(validate(&program), Vec::<String>::new());
    }

    #[test]
    fn broken_functions_are_reported() {
        let cases: Vec<(Program, &str)> = vec![
            (
                function(
                    &[Type::I32],
                    vec![Inst::Copy {
                        dst: l(0),
                        src: l(7),
                    }],
                    Terminator::Return(None),
                    Type::Void,
                ),
                "undefined local %7",
            ),
            (
                function(
                    &[Type::I8],
                    vec![Inst::Const {
                        dst: l(0),
                        value: Const::Int(300),
                    }],
                    Terminator::Return(None),
                    Type::Void,
                ),
                "constant does not fit",
            ),
            (
                function(
                    &[Type::I32, Type::I64, Type::I32],
                    vec![Inst::Binary {
                        dst: l(2),
                        op: BinOp::Add,
                        lhs: l(0),
                        rhs: l(1),
                        overflow: Overflow::Wrap,
                    }],
                    Terminator::Return(None),
                    Type::Void,
                ),
                "add of i32 and i64",
            ),
            (
                function(
                    &[Type::I32],
                    vec![],
                    Terminator::Branch {
                        cond: l(0),
                        then: BlockId(0),
                        otherwise: BlockId(0),
                    },
                    Type::Void,
                ),
                "branch condition",
            ),
            (
                function(&[], vec![], Terminator::Goto(BlockId(5)), Type::Void),
                "missing bb5",
            ),
            (
                function(&[], vec![], Terminator::Return(None), Type::I32),
                "returns no value",
            ),
            (
                function(
                    &[Type::Str, Type::Str],
                    vec![Inst::Convert {
                        dst: l(1),
                        src: l(0),
                    }],
                    Terminator::Return(None),
                    Type::Void,
                ),
                "cannot convert str",
            ),
            (
                function(
                    &[Type::Bool],
                    vec![Inst::Call {
                        dst: None,
                        func: FuncId(9),
                        args: vec![],
                    }],
                    Terminator::Return(None),
                    Type::Void,
                ),
                "missing function",
            ),
        ];
        for (program, expected) in cases {
            let errors = validate(&program);
            assert!(
                errors.iter().any(|e| e.contains(expected)),
                "expected `{expected}` in {errors:?}"
            );
        }
    }
}

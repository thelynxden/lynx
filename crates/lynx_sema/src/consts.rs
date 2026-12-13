//! Compile-time evaluation of constant expressions (Specification §6.4).
//!
//! Integer constants are computed exactly in `i128`; whether the result fits its type is
//! decided by the caller. Floating-point expressions are not folded.

use lynx_syntax::ast::{Ast, BinaryOp, ExprId, ExprKind, Literal, UnaryOp};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Const {
    Int(i128),
    Bool(bool),
    Char(char),
    Str(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstError {
    DivisionByZero,
    /// The exact result does not even fit in 128 bits, or a shift is too large.
    Overflow,
}

/// Evaluates `expr` if it is a constant expression. `lookup` gives the value of a name
/// that refers to a constant (a `final` variable with a constant initializer).
///
/// Returns `None` when the expression is not constant.
pub fn eval(
    ast: &Ast,
    expr: ExprId,
    lookup: &dyn Fn(ExprId) -> Option<Const>,
) -> Option<Result<Const, ConstError>> {
    Some(match &ast[expr].kind {
        ExprKind::Literal(literal) => Ok(match literal {
            Literal::Int { value, .. } => Const::Int(*value as i128),
            Literal::Bool(value) => Const::Bool(*value),
            Literal::Char(c) => Const::Char(*c),
            Literal::String(s) => Const::Str(s.clone()),
            Literal::Float { .. } | Literal::Null => return None,
        }),
        ExprKind::Name { type_args, .. } if type_args.is_empty() => Ok(lookup(expr)?),
        ExprKind::Unary { op, operand } => {
            let value = match eval(ast, *operand, lookup)? {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            match (op, value) {
                (UnaryOp::Neg, Const::Int(v)) => Ok(Const::Int(-v)),
                (UnaryOp::Plus, Const::Int(v)) => Ok(Const::Int(v)),
                (UnaryOp::BitNot, Const::Int(v)) => Ok(Const::Int(!v)),
                (UnaryOp::Not, Const::Bool(v)) => Ok(Const::Bool(!v)),
                _ => return None,
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let left = match eval(ast, *lhs, lookup)? {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let right = match eval(ast, *rhs, lookup)? {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            binary(*op, left, right)?
        }
        _ => return None,
    })
}

fn binary(op: BinaryOp, left: Const, right: Const) -> Option<Result<Const, ConstError>> {
    use BinaryOp as B;
    Some(match (left, right) {
        (Const::Int(a), Const::Int(b)) => {
            let overflow = || ConstError::Overflow;
            match op {
                B::Add => a.checked_add(b).map(Const::Int).ok_or_else(overflow),
                B::Sub => a.checked_sub(b).map(Const::Int).ok_or_else(overflow),
                B::Mul => a.checked_mul(b).map(Const::Int).ok_or_else(overflow),
                B::Div | B::Rem if b == 0 => Err(ConstError::DivisionByZero),
                // Integer division truncates toward zero, like the generated code.
                B::Div => a.checked_div(b).map(Const::Int).ok_or_else(overflow),
                B::Rem => a.checked_rem(b).map(Const::Int).ok_or_else(overflow),
                B::BitAnd => Ok(Const::Int(a & b)),
                B::BitOr => Ok(Const::Int(a | b)),
                B::BitXor => Ok(Const::Int(a ^ b)),
                B::Shl | B::Shr => {
                    let Ok(shift) = u32::try_from(b) else {
                        return Some(Err(ConstError::Overflow));
                    };
                    if shift >= 64 {
                        // Larger shifts are masked at run time; never a sensible constant.
                        Err(ConstError::Overflow)
                    } else if op == B::Shl {
                        a.checked_shl(shift).map(Const::Int).ok_or_else(overflow)
                    } else {
                        Ok(Const::Int(a >> shift))
                    }
                }
                B::Eq => Ok(Const::Bool(a == b)),
                B::NotEq => Ok(Const::Bool(a != b)),
                B::Lt => Ok(Const::Bool(a < b)),
                B::LtEq => Ok(Const::Bool(a <= b)),
                B::Gt => Ok(Const::Bool(a > b)),
                B::GtEq => Ok(Const::Bool(a >= b)),
                B::And | B::Or | B::Coalesce => return None,
            }
        }
        (Const::Bool(a), Const::Bool(b)) => Ok(Const::Bool(match op {
            B::And | B::BitAnd => a && b,
            B::Or | B::BitOr => a || b,
            B::BitXor | B::NotEq => a != b,
            B::Eq => a == b,
            _ => return None,
        })),
        (Const::Str(a), Const::Str(b)) => match op {
            B::Add => Ok(Const::Str(a + &b)),
            B::Eq => Ok(Const::Bool(a == b)),
            B::NotEq => Ok(Const::Bool(a != b)),
            _ => return None,
        },
        (Const::Char(a), Const::Char(b)) => match op {
            B::Eq => Ok(Const::Bool(a == b)),
            B::NotEq => Ok(Const::Bool(a != b)),
            _ => return None,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lynx_diagnostics::SourceMap;
    use lynx_syntax::ast::{Item, StmtKind};

    /// Evaluates the initializer of `x` in `void main() { var x = <expr>; }`.
    fn eval_text(expr: &str) -> Option<Result<Const, ConstError>> {
        let mut sources = SourceMap::new();
        let text = format!("void main()\n{{\n    var x = {expr};\n}}\n");
        let file = sources.add("const.lynx", text);
        let parsed = lynx_syntax::parse(file, sources.file(file).text());
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let module = parsed.module;
        let Item::Decl {
            decl: lynx_syntax::ast::Decl::Function(main),
            ..
        } = &module.items[0]
        else {
            panic!("expected main");
        };
        let stmt = main.body.as_ref().unwrap().stmts[0];
        let StmtKind::Var(decl) = &module.ast[stmt].kind else {
            panic!("expected a declaration");
        };
        eval(&module.ast, decl.init.unwrap(), &|_| None)
    }

    fn int(expr: &str) -> i128 {
        match eval_text(expr) {
            Some(Ok(Const::Int(value))) => value,
            other => panic!("{expr}: {other:?}"),
        }
    }

    #[test]
    fn integer_arithmetic_is_exact() {
        assert_eq!(int("1 + 2 * 3"), 7);
        assert_eq!(int("-128"), -128);
        assert_eq!(
            int("2147483647 + 1"),
            2_147_483_648,
            "range is checked by the caller"
        );
        assert_eq!(int("18446744073709551615"), u64::MAX as i128);
        assert_eq!(int("0xFF & 0x0F | 0x30"), 0x3F);
        assert_eq!(int("1 << 10"), 1024);
        assert_eq!(int("-7 / 2"), -3, "truncates toward zero");
        assert_eq!(int("-7 % 2"), -1);
        assert_eq!(int("~0"), -1);
    }

    #[test]
    fn errors() {
        assert_eq!(eval_text("1 / 0"), Some(Err(ConstError::DivisionByZero)));
        assert_eq!(
            eval_text("5 % (2 - 2)"),
            Some(Err(ConstError::DivisionByZero))
        );
        assert_eq!(eval_text("1 << 64"), Some(Err(ConstError::Overflow)));
        assert_eq!(eval_text("1 << -1"), Some(Err(ConstError::Overflow)));
    }

    #[test]
    fn booleans_strings_and_characters() {
        assert_eq!(eval_text("!true || 1 < 2"), Some(Ok(Const::Bool(true))));
        assert_eq!(
            eval_text("\"Ly\" + \"nx\""),
            Some(Ok(Const::Str("Lynx".to_string())))
        );
        assert_eq!(eval_text("'a' == 'b'"), Some(Ok(Const::Bool(false))));
    }

    #[test]
    fn non_constants_are_not_folded() {
        assert_eq!(eval_text("y + 1"), None);
        assert_eq!(eval_text("1.5"), None);
        assert_eq!(eval_text("f()"), None);
        assert_eq!(
            eval_text("1 + \"a\""),
            None,
            "mixed types are left to the type checker"
        );
    }
}

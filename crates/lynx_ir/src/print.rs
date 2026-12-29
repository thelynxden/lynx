//! Text form of the IR, for `lynxc build --dump-ir` and snapshot tests (T4.5).

use std::fmt::{self, Write as _};

use crate::ir::*;

pub fn print_program(program: &Program) -> String {
    let mut out = String::new();
    for def in &program.structs {
        let fields: Vec<String> = def
            .fields
            .iter()
            .map(|f| format!("{}: {}", f.name, program.type_name(f.ty)))
            .collect();
        if fields.is_empty() {
            writeln!(out, "struct {} {{}}", def.name).unwrap();
        } else {
            writeln!(out, "struct {} {{ {} }}", def.name, fields.join(", ")).unwrap();
        }
    }
    for def in &program.enums {
        writeln!(out, "enum {} {{ {} }}", def.name, def.constants.join(", ")).unwrap();
    }
    // `Object` (class 0) is in every program; only classes the program declares are shown.
    for def in program.classes.iter().skip(1) {
        let parent = def
            .parent
            .map_or_else(String::new, |p| program.classes[p.0 as usize].name.clone());
        let fields: Vec<String> = def
            .fields
            .iter()
            .map(|f| format!("{}: {}", f.name, program.type_name(f.ty)))
            .collect();
        let vtable: Vec<String> = def
            .vtable
            .iter()
            .map(|f| {
                f.map_or_else(
                    || "abstract".to_string(),
                    |f| program.functions[f.0 as usize].name.clone(),
                )
            })
            .collect();
        writeln!(
            out,
            "{}class {} extends {parent} {{ {} }} vtable [{}]",
            if def.is_abstract { "abstract " } else { "" },
            def.name,
            fields.join(", "),
            vtable.join(", ")
        )
        .unwrap();
        for (interface, slots) in &def.itables {
            let slots: Vec<String> = slots
                .iter()
                .map(|f| {
                    f.map_or_else(
                        || "abstract".to_string(),
                        |f| program.functions[f.0 as usize].name.clone(),
                    )
                })
                .collect();
            writeln!(
                out,
                "  implements {} [{}]",
                program.interfaces[interface.0 as usize].name,
                slots.join(", ")
            )
            .unwrap();
        }
    }
    if !program.structs.is_empty() || !program.enums.is_empty() || program.classes.len() > 1 {
        out.push('\n');
    }
    for global in &program.globals {
        let init = global
            .init
            .as_ref()
            .map_or_else(|| "default".to_string(), constant);
        let ty = program.type_name(global.ty);
        writeln!(out, "global {}: {ty} = {init}", global.name).unwrap();
    }
    if !program.globals.is_empty() {
        out.push('\n');
    }
    for (index, function) in program.functions.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        print_function(&mut out, program, FuncId(index as u32), function).unwrap();
    }
    out
}

fn print_function(out: &mut String, program: &Program, id: FuncId, f: &Function) -> fmt::Result {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|&p| format!("%{}: {}", p.0, program.type_name(f.local_type(p))))
        .collect();
    let kind = if f.native {
        "native fn"
    } else if f.is_abstract {
        "abstract fn"
    } else {
        "fn"
    };
    writeln!(
        out,
        "{kind} {}({}) -> {} [{}]",
        f.name,
        params.join(", "),
        program.type_name(f.ret),
        f.symbol
    )?;
    for (index, local) in f.locals.iter().enumerate() {
        let id = LocalId(index as u32);
        if f.params.contains(&id) {
            continue;
        }
        let ty = program.type_name(local.ty);
        match &local.name {
            Some(name) => writeln!(out, "  %{index}: {ty} ({name})")?,
            None => writeln!(out, "  %{index}: {ty}")?,
        }
    }
    for (index, block) in f.blocks.iter().enumerate() {
        writeln!(out, "bb{index}:")?;
        for (at, inst) in block.insts.iter().enumerate() {
            let mut text = instruction(program, f, inst);
            // What the optimizer proved (crate::opt).
            match inst {
                Inst::New { dst, .. } if program.facts.stack.contains(&(id, *dst)) => {
                    text = text.replacen(" = new ", " = new stack ", 1);
                }
                Inst::ArrayGet { .. } | Inst::ArraySet { .. }
                    if program.facts.in_bounds.contains(&(
                        id,
                        BlockId(index as u32),
                        at as u32,
                    )) =>
                {
                    text.push_str(" unchecked");
                }
                _ => {}
            }
            writeln!(out, "  {text}")?;
        }
        writeln!(out, "  {}", terminator(&block.terminator))?;
    }
    Ok(())
}

fn constant(value: &Const) -> String {
    match value {
        Const::Int(v) => v.to_string(),
        Const::Float(v) => format!("{v:?}"),
        Const::Bool(v) => v.to_string(),
        Const::Char(c) => format!("{c:?}"),
        Const::Str(s) => format!("{s:?}"),
    }
}

fn checked(overflow: Overflow) -> &'static str {
    match overflow {
        Overflow::Trap => ".trap",
        Overflow::Wrap => "",
    }
}

/// `name` of field `field` of the struct in `local`.
fn field_name(program: &Program, f: &Function, local: LocalId, field: u32) -> String {
    match f.local_type(local) {
        Type::Struct(id) => program.structs[id.0 as usize].fields[field as usize]
            .name
            .clone(),
        _ => format!("#{field}"),
    }
}

fn instruction(program: &Program, f: &Function, inst: &Inst) -> String {
    match inst {
        Inst::Const { dst, value } => format!("%{} = const {}", dst.0, constant(value)),
        Inst::Copy { dst, src } => format!("%{} = %{}", dst.0, src.0),
        Inst::Unary {
            dst,
            op,
            src,
            overflow,
        } => {
            let name = match op {
                UnOp::Neg => "neg",
                UnOp::Not => "not",
                UnOp::BitNot => "bitnot",
            };
            format!("%{} = {name}{} %{}", dst.0, checked(*overflow), src.0)
        }
        Inst::Binary {
            dst,
            op,
            lhs,
            rhs,
            overflow,
        } => format!(
            "%{} = {}{} %{}, %{}",
            dst.0,
            op.name(),
            checked(*overflow),
            lhs.0,
            rhs.0
        ),
        Inst::Convert { dst, src } => format!("%{} = convert %{}", dst.0, src.0),
        Inst::ToString { dst, src } => format!("%{} = to_string %{}", dst.0, src.0),
        Inst::Concat { dst, lhs, rhs } => format!("%{} = concat %{}, %{}", dst.0, lhs.0, rhs.0),
        Inst::StrOp { dst, op, args } => {
            let args: Vec<String> = args.iter().map(|a| format!("%{}", a.0)).collect();
            format!("%{} = str.{} {}", dst.0, op.name(), args.join(", "))
        }
        Inst::Print {
            src,
            newline,
            error,
        } => {
            let name = match (*newline, *error) {
                (true, false) => "println",
                (false, false) => "print",
                (true, true) => "println_error",
                (false, true) => "print_error",
            };
            match src {
                Some(src) => format!("{name} %{}", src.0),
                None => name.to_string(),
            }
        }
        Inst::Call { dst, func, args } => {
            let args: Vec<String> = args.iter().map(|a| format!("%{}", a.0)).collect();
            let name = &program.functions[func.0 as usize].name;
            match dst {
                Some(dst) => format!("%{} = call {name}({})", dst.0, args.join(", ")),
                None => format!("call {name}({})", args.join(", ")),
            }
        }
        Inst::LoadGlobal { dst, global } => {
            format!(
                "%{} = load {}",
                dst.0, program.globals[global.0 as usize].name
            )
        }
        Inst::StoreGlobal { global, src } => {
            format!(
                "store {}, %{}",
                program.globals[global.0 as usize].name, src.0
            )
        }
        Inst::Await { dst, task, .. } => match dst {
            Some(dst) => format!("%{} = await %{}", dst.0, task.0),
            None => format!("await %{}", task.0),
        },
        Inst::Struct { dst, fields } => {
            let fields: Vec<String> = fields.iter().map(|a| format!("%{}", a.0)).collect();
            let name = program.type_name(f.local_type(*dst));
            format!("%{} = {name} {{ {} }}", dst.0, fields.join(", "))
        }
        Inst::Field { dst, src, field } => format!(
            "%{} = %{}.{}",
            dst.0,
            src.0,
            field_name(program, f, *src, *field)
        ),
        Inst::SetField { dst, field, src } => format!(
            "%{}.{} = %{}",
            dst.0,
            field_name(program, f, *dst, *field),
            src.0
        ),
        Inst::New { dst, class } => {
            format!(
                "%{} = new {}",
                dst.0, program.classes[class.0 as usize].name
            )
        }
        Inst::GetField {
            dst,
            object,
            class,
            field,
        } => format!(
            "%{} = %{}->{}",
            dst.0, object.0, program.classes[class.0 as usize].fields[*field as usize].name
        ),
        Inst::PutField {
            object,
            class,
            field,
            src,
        } => format!(
            "%{}->{} = %{}",
            object.0, program.classes[class.0 as usize].fields[*field as usize].name, src.0
        ),
        Inst::CallVirtual {
            dst, slot, args, ..
        } => {
            let args: Vec<String> = args.iter().map(|a| format!("%{}", a.0)).collect();
            match dst {
                Some(dst) => format!("%{} = call virtual #{slot}({})", dst.0, args.join(", ")),
                None => format!("call virtual #{slot}({})", args.join(", ")),
            }
        }
        Inst::CallInterface {
            dst,
            interface,
            slot,
            args,
        } => {
            let args: Vec<String> = args.iter().map(|a| format!("%{}", a.0)).collect();
            let name = &program.interfaces[interface.0 as usize].name;
            match dst {
                Some(dst) => format!("%{} = call {name}#{slot}({})", dst.0, args.join(", ")),
                None => format!("call {name}#{slot}({})", args.join(", ")),
            }
        }
        Inst::ObjectToString { dst, object } => {
            format!("%{} = object.to_string %{}", dst.0, object.0)
        }
        Inst::IdentityHash { dst, object } => format!("%{} = object.hash %{}", dst.0, object.0),
        Inst::Hash { dst, src } => format!("%{} = hash %{}", dst.0, src.0),
        Inst::StringChars { dst, src } => format!("%{} = str.chars %{}", dst.0, src.0),
        Inst::CheckedBinary {
            dst,
            overflowed,
            op,
            lhs,
            rhs,
        } => format!(
            "%{}, %{} = checked.{op:?} %{}, %{}",
            dst.0, overflowed.0, lhs.0, rhs.0
        )
        .to_lowercase(),
        Inst::InstanceOf { dst, object, test } => format!(
            "%{} = %{} is {}",
            dst.0,
            object.0,
            test_name(program, *test)
        ),
        Inst::CheckCast { object, test } => {
            format!("check %{} is {}", object.0, test_name(program, *test))
        }
        Inst::NewArray { dst, len, unset } => format!(
            "%{} = new {}[%{}]{}",
            dst.0,
            program.type_name(array_element(program, f, *dst)),
            len.0,
            if *unset { " unset" } else { "" }
        ),
        Inst::ArrayGet { dst, array, index } => {
            format!("%{} = %{}[%{}]", dst.0, array.0, index.0)
        }
        Inst::ArraySet { array, index, src } => {
            format!("%{}[%{}] = %{}", array.0, index.0, src.0)
        }
        Inst::ArrayLength { dst, array } => format!("%{} = length %{}", dst.0, array.0),
        Inst::ArrayCopy {
            args: [from, start, to, at, count],
        } => format!(
            "copy %{}[%{}] to %{}[%{}], %{} elements",
            from.0, start.0, to.0, at.0, count.0
        ),
        Inst::Null { dst } => format!("%{} = null", dst.0),
        Inst::IsNull { dst, src } => format!("%{} = is_null %{}", dst.0, src.0),
        Inst::Wrap { dst, src } => format!("%{} = wrap %{}", dst.0, src.0),
        Inst::Unwrap { dst, src } => format!("%{} = unwrap %{}", dst.0, src.0),
        Inst::CheckNull { src } => format!("check_not_null %{}", src.0),
        Inst::TryEnter { handler } => format!("try bb{}", handler.0),
        Inst::TryExit => "end_try".to_string(),
        Inst::CatchValue { dst } => format!("%{} = caught", dst.0),
        Inst::TypeName { dst, object } => format!("%{} = type_name %{}", dst.0, object.0),
        Inst::StackTrace { dst } => format!("%{} = stack_trace", dst.0),
    }
}

fn array_element(program: &Program, f: &Function, array: LocalId) -> Type {
    match f.local_type(array) {
        Type::Array(id) => program.element(id),
        other => other,
    }
}

fn test_name(program: &Program, test: TypeTest) -> &str {
    match test {
        TypeTest::Class(c) => &program.classes[c.0 as usize].name,
        TypeTest::Interface(i) => &program.interfaces[i.0 as usize].name,
    }
}

fn terminator(terminator: &Terminator) -> String {
    match terminator {
        Terminator::Goto(target) => format!("goto bb{}", target.0),
        Terminator::Branch {
            cond,
            then,
            otherwise,
        } => format!("branch %{}, bb{}, bb{}", cond.0, then.0, otherwise.0),
        Terminator::Return(Some(value)) => format!("return %{}", value.0),
        Terminator::Return(None) => "return".to_string(),
        Terminator::Throw(value) => format!("throw %{}", value.0),
        Terminator::Unreachable => "unreachable".to_string(),
    }
}

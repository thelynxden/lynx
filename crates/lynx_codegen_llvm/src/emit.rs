//! Lynx IR to LLVM IR text (docs/TASKS.md T18.2).
//!
//! Like the C backend, every IR local lives in a stack slot (`alloca`), which LLVM's
//! `mem2reg` turns into SSA values when optimizing. Checked arithmetic uses LLVM's
//! overflow intrinsics; runtime errors call the same runtime functions as the C backend.
//!
//! Exceptions are zero-cost (T18.4): a call inside a `try` region is an `invoke` whose
//! unwind edge leads to the region's handler block. On Windows the handler is entered
//! through `catchswitch`/`catchpad`/`catchret` with the runtime's SEH filter; elsewhere
//! through a catch-all `landingpad` with the runtime's personality function.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use lynx_ir::ir::*;

use crate::abi::{Arg, C, Eh, Lowered, Ret, Target};
use crate::debug::{DebugInfo, Sources};

type Result<T> = std::result::Result<T, String>;

/// Runtime functions the generated code calls, with their C signatures.
const RUNTIME: &[(&str, C, &[C])] = &[
    ("lynx_overflow", C::Void, &[]),
    ("lynx_division_by_zero", C::Void, &[]),
    ("lynx_unreachable", C::Void, &[]),
    ("lynx_null_exception", C::Void, &[]),
    ("lynx_index_out_of_bounds", C::Void, &[C::I32, C::I32]),
    ("lynx_throw", C::Void, &[C::Ptr]),
    ("lynx_caught", C::Ptr, &[]),
    ("lynx_new", C::Ptr, &[C::Ptr]),
    ("lynx_new_array", C::Ptr, &[C::I32, C::I64]),
    ("lynx_new_array_of", C::Ptr, &[C::I32, C::I64, C::Ptr]),
    ("lynx_new_array_unset", C::Ptr, &[C::I32, C::I64, C::Ptr]),
    (
        "lynx_array_copy",
        C::Void,
        &[C::Ptr, C::I32, C::Ptr, C::I32, C::I32, C::I64],
    ),
    ("lynx_gc_remember", C::Void, &[C::Ptr]),
    ("lynx_gc_store", C::Void, &[C::Ptr, C::Ptr]),
    ("lynx_gc_add_roots", C::Void, &[C::Ptr, C::I64]),
    ("lynx_args", C::Ptr, &[C::I32, C::Ptr]),
    ("lynx_object_to_string", C::Str, &[C::Ptr]),
    ("lynx_identity_hash", C::I32, &[C::Ptr]),
    ("lynx_interface_method", C::Ptr, &[C::Ptr, C::I32, C::I32]),
    ("lynx_is_class", C::Bool, &[C::Ptr, C::Ptr]),
    ("lynx_is_interface", C::Bool, &[C::Ptr, C::I32]),
    ("lynx_cast_class", C::Void, &[C::Ptr, C::Ptr]),
    ("lynx_cast_interface", C::Void, &[C::Ptr, C::I32, C::Str]),
    ("lynx_trace_push", C::Void, &[C::Ptr]),
    ("lynx_trace_pop", C::Void, &[]),
    ("lynx_trace_mark", C::I32, &[]),
    ("lynx_trace_reset", C::Void, &[C::I32]),
    ("lynx_stack_trace", C::Str, &[]),
    ("lynx_type_name", C::Str, &[C::Ptr]),
    ("lynx_str_concat", C::Str, &[C::Str, C::Str]),
    ("lynx_str_eq", C::Bool, &[C::Str, C::Str]),
    ("lynx_str_from_i64", C::Str, &[C::I64]),
    ("lynx_str_from_u64", C::Str, &[C::I64]),
    ("lynx_str_from_f64", C::Str, &[C::F64]),
    ("lynx_str_from_f32", C::Str, &[C::F32]),
    ("lynx_str_from_bool", C::Str, &[C::Bool]),
    ("lynx_str_from_char", C::Str, &[C::I32]),
    ("lynx_str_length", C::I32, &[C::Str]),
    ("lynx_str_is_empty", C::Bool, &[C::Str]),
    ("lynx_str_trim", C::Str, &[C::Str]),
    ("lynx_str_to_upper", C::Str, &[C::Str]),
    ("lynx_str_to_lower", C::Str, &[C::Str]),
    ("lynx_str_contains", C::Bool, &[C::Str, C::Str]),
    ("lynx_str_starts_with", C::Bool, &[C::Str, C::Str]),
    ("lynx_str_ends_with", C::Bool, &[C::Str, C::Str]),
    ("lynx_str_index_of", C::I32, &[C::Str, C::Str]),
    ("lynx_str_compare", C::I32, &[C::Str, C::Str]),
    ("lynx_str_substring", C::Str, &[C::Str, C::I32, C::I32]),
    ("lynx_str_chars", C::Ptr, &[C::Str]),
    ("lynx_print", C::Void, &[C::Str]),
    ("lynx_println", C::Void, &[C::Str]),
    ("lynx_println_empty", C::Void, &[]),
    ("lynx_eprintln", C::Void, &[C::Str]),
    ("lynx_char_from_i64", C::I32, &[C::I64]),
];

/// Runtime functions that never return.
const NORETURN: &[&str] = &[
    "lynx_overflow",
    "lynx_division_by_zero",
    "lynx_unreachable",
    "lynx_null_exception",
    "lynx_index_out_of_bounds",
    "lynx_throw",
];

/// Runtime functions that cannot throw, called with `call` even inside `try` regions.
const NOTHROW: &[&str] = &[
    "lynx_caught",
    "lynx_trace_push",
    "lynx_trace_pop",
    "lynx_trace_mark",
    "lynx_trace_reset",
];

/// Bytes before an array's first element (`sizeof(lynx_array)`).
const ARRAY_HEADER: u64 = 16;
/// Bytes of an object's header (`sizeof(lynx_object)`).
const OBJECT_HEADER: u64 = 16;
/// Where the write barrier finds an object's `barrier` byte: in the collector's header,
/// just before the object (runtime/src/lynx_gc.c, `gc_header`).
const BARRIER_OFFSET: i64 = -6;

/// A byte of the header that the collector does not use: 1 for an object on the stack.
const STACK_OFFSET: i64 = -1;
/// Bytes of the collector's header (`sizeof(gc_header)`), and its first word for a new
/// object: the kind `GC_OBJECT`, no mark, no barrier.
const GC_HEADER: u64 = 8;
const GC_OBJECT: u64 = 3;
/// The collector's size classes (`GC_CLASSES`). The first 16 are cells of 16 bytes, 32, and
/// so on up to 256: objects that fit in them are allocated by compiled code.
const GC_CLASSES: u64 = 39;
const INLINE_CELL_MAX: u64 = 256;

/// `thread_locals`: the C compiler that links the program has the platform's own
/// thread-local variables, so compiled code can use the runtime's.
pub fn emit(
    program: &Program,
    target: &Target,
    sources: Option<&Sources>,
    thread_locals: bool,
) -> Result<String> {
    let mut g = Gen {
        p: program,
        t: target,
        decls: BTreeMap::new(),
        globals: String::new(),
        functions: String::new(),
        strings: HashMap::new(),
        string_defs: String::new(),
        thunks: HashMap::new(),
        hash_str: false,
        aliases: Vec::new(),
        thread_locals,
        debug: sources.map(|s| DebugInfo::new(s, program)),
    };
    g.types_and_globals();
    g.class_info()?;
    for (index, function) in program.functions.iter().enumerate() {
        if function.native || function.is_abstract {
            continue;
        }
        FnGen::new(&mut g, function, FuncId(index as u32)).emit()?;
    }
    g.entry()?;
    Ok(g.finish())
}

/// The whole module's state.
struct Gen<'a> {
    p: &'a Program,
    t: &'a Target,
    /// Declarations of external functions and intrinsics, by name.
    decls: BTreeMap<String, String>,
    globals: String,
    functions: String,
    /// String constants by content: the global's name.
    strings: HashMap<Vec<u8>, String>,
    string_defs: String,
    /// Adapters from the Lynx convention to `native` functions, for vtables.
    thunks: HashMap<u32, String>,
    hash_str: bool,
    /// What memory accesses reach, by name, for LLVM's alias analysis (`Gen::alias`).
    aliases: Vec<String>,
    thread_locals: bool,
    debug: Option<DebugInfo>,
}

/// The number of the first alias metadata node; debug information counts up from 0.
const ALIAS_NODES: usize = 100_000_000;

fn quote(name: &str) -> String {
    format!("@\"{}\"", name.replace('\\', "\\5C").replace('"', "\\22"))
}

/// An LLVM string literal's body: printable ASCII as is, other bytes as `\XX`.
fn bytes_literal(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &b in bytes {
        if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            write!(out, "\\{b:02X}").unwrap();
        }
    }
    out
}

impl<'a> Gen<'a> {
    /// The `!tbaa` suffix of a load or store of `what`: a class's field, the elements of
    /// arrays, their lengths. Accesses with different names never reach the same memory, so
    /// LLVM can keep a list's `count` in a register while its elements change.
    fn alias(&mut self, what: &str) -> String {
        let index = match self.aliases.iter().position(|a| a == what) {
            Some(index) => index,
            None => {
                self.aliases.push(what.to_string());
                self.aliases.len() - 1
            }
        };
        format!(", !tbaa !{}", ALIAS_NODES + 2 + 2 * index)
    }

    /// The alias name of a field: the class that declares it, and its place there, since a
    /// subclass object can also be used as one of its superclass.
    fn field_alias(&mut self, class: ClassId, field: u32) -> String {
        let mut owner = class;
        while let Some(parent) = self.p.classes[owner.0 as usize].parent
            && (field as usize) < self.p.classes[parent.0 as usize].fields.len()
        {
            owner = parent;
        }
        self.alias(&format!("field {}.{field}", owner.0))
    }

    /// Release builds start functions at a cache line. How fast a small function runs depends
    /// on where in one it starts: 12% for `fib`, decided by the size of whatever code happens
    /// to come before it.
    fn function_alignment(&self) -> &'static str {
        if self.debug.is_none() {
            " align 64"
        } else {
            ""
        }
    }

    fn ty(&self, ty: Type) -> String {
        match ty {
            Type::Void => "void".into(),
            Type::Bool => "i1".into(),
            Type::I8 | Type::U8 => "i8".into(),
            Type::I16 | Type::U16 => "i16".into(),
            Type::I32 | Type::U32 | Type::Char | Type::Enum(_) => "i32".into(),
            Type::I64 | Type::U64 => "i64".into(),
            Type::F32 => "float".into(),
            Type::F64 => "double".into(),
            Type::Str => "%lynx.str".into(),
            Type::Struct(id) => format!("%s{}", id.0),
            Type::Object | Type::Array(_) => "ptr".into(),
            Type::Option(id) => format!("%o{}", id.0),
        }
    }

    /// Size and alignment, as C lays the type out (every target is 64-bit).
    fn layout(&self, ty: Type) -> (u64, u64) {
        match ty {
            Type::Void => (0, 1),
            Type::Bool | Type::I8 | Type::U8 => (1, 1),
            Type::I16 | Type::U16 => (2, 2),
            Type::I32 | Type::U32 | Type::F32 | Type::Char | Type::Enum(_) => (4, 4),
            Type::I64 | Type::U64 | Type::F64 | Type::Object | Type::Array(_) => (8, 8),
            Type::Str => (16, 8),
            Type::Struct(id) => {
                let fields = &self.p.structs[id.0 as usize].fields;
                if fields.is_empty() {
                    return (1, 1);
                }
                let parts: Vec<(u64, u64)> = fields.iter().map(|f| self.layout(f.ty)).collect();
                compound(&parts)
            }
            Type::Option(id) => compound(&[(1, 1), self.layout(self.p.option_value(id))]),
        }
    }

    /// The byte offsets of the pointers in a value of `ty` placed at `base`, for the
    /// collector (runtime/src/lynx_gc.c): object and array references, and strings' text.
    fn pointers(&self, ty: Type, base: u64, out: &mut Vec<u64>) {
        match ty {
            Type::Object | Type::Array(_) | Type::Str => out.push(base),
            Type::Struct(id) => {
                let mut offset: u64 = 0;
                for field in &self.p.structs[id.0 as usize].fields {
                    let (size, align) = self.layout(field.ty);
                    offset = offset.next_multiple_of(align);
                    self.pointers(field.ty, base + offset, out);
                    offset += size;
                }
            }
            Type::Option(id) => {
                let value = self.p.option_value(id);
                let (_, align) = self.layout(value);
                self.pointers(value, base + 1u64.next_multiple_of(align), out);
            }
            _ => {}
        }
    }

    fn has_pointers(&self, ty: Type) -> bool {
        let mut out = Vec::new();
        self.pointers(ty, 0, &mut out);
        !out.is_empty()
    }

    /// A `%lynx.layout` constant named `name`: `size` bytes, pointers at `offsets`.
    fn layout_constant(out: &mut String, name: &str, size: u64, offsets: &[u64]) {
        let list: Vec<String> = offsets.iter().map(|o| format!("i32 {o}")).collect();
        writeln!(
            out,
            "{name}.offsets = private unnamed_addr constant [{} x i32] [{}]",
            offsets.len(),
            list.join(", ")
        )
        .unwrap();
        writeln!(
            out,
            "{name} = private unnamed_addr constant %lynx.layout {{ i32 {size}, i32 {}, ptr {name}.offsets }}",
            offsets.len()
        )
        .unwrap();
    }

    /// The default value of a type, as an LLVM constant (without its type).
    fn default(&self, ty: Type) -> String {
        match ty {
            Type::Bool => "false".into(),
            Type::F32 | Type::F64 => "0.0".into(),
            Type::Str => "{ ptr @lynx.empty, i64 0 }".into(),
            Type::Object | Type::Array(_) => "null".into(),
            Type::Struct(id) => {
                let fields = &self.p.structs[id.0 as usize].fields;
                if fields.is_empty() {
                    return "zeroinitializer".into();
                }
                let parts: Vec<String> = fields
                    .iter()
                    .map(|f| format!("{} {}", self.ty(f.ty), self.default(f.ty)))
                    .collect();
                format!("{{ {} }}", parts.join(", "))
            }
            Type::Option(id) => {
                let value = self.p.option_value(id);
                format!("{{ i1 false, {} {} }}", self.ty(value), self.default(value))
            }
            _ => "0".into(),
        }
    }

    fn constant(&mut self, value: &Const, ty: Type) -> String {
        match value {
            Const::Int(v) => int_constant(*v, ty),
            Const::Float(v) => {
                let v = if ty == Type::F32 {
                    f64::from(*v as f32)
                } else {
                    *v
                };
                format!("0x{:016X}", v.to_bits())
            }
            Const::Bool(b) => b.to_string(),
            Const::Char(c) => (*c as u32).to_string(),
            Const::Str(s) => {
                let data = self.string(s.as_bytes());
                format!("{{ ptr {data}, i64 {} }}", s.len())
            }
        }
    }

    /// A private constant with the bytes (and a terminating zero, for C), by name.
    fn string(&mut self, bytes: &[u8]) -> String {
        if let Some(name) = self.strings.get(bytes) {
            return name.clone();
        }
        let name = format!("@.str{}", self.strings.len());
        writeln!(
            self.string_defs,
            "{name} = private unnamed_addr constant [{} x i8] c\"{}\\00\", align 1",
            bytes.len() + 1,
            bytes_literal(bytes)
        )
        .unwrap();
        self.strings.insert(bytes.to_vec(), name.clone());
        name
    }

    fn declare_runtime(&mut self, name: &str) -> (C, &'static [C]) {
        let &(_, ret, params) = RUNTIME
            .iter()
            .find(|(n, _, _)| *n == name)
            .unwrap_or_else(|| panic!("unknown runtime function {name}"));
        let lowered = self.t.lower(ret, params);
        let noreturn = NORETURN.contains(&name);
        self.declare_c(name, &lowered, noreturn);
        (ret, params)
    }

    fn declare_c(&mut self, name: &str, lowered: &Lowered, noreturn: bool) {
        let attrs = if noreturn { " noreturn" } else { "" };
        self.decls.entry(name.to_string()).or_insert_with(|| {
            format!(
                "declare {} {}({}){attrs}",
                lowered.ret_type(),
                quote(name),
                lowered.param_types().join(", ")
            )
        });
    }

    fn declare(&mut self, name: &str, text: &str) {
        self.decls
            .entry(name.to_string())
            .or_insert_with(|| text.to_string());
    }

    fn types_and_globals(&mut self) {
        let mut out = String::new();
        out.push_str("%lynx.str = type { ptr, i64 }\n");
        out.push_str("%lynx.object = type { ptr, i32 }\n");
        out.push_str("%lynx.class = type { %lynx.str, ptr, ptr, ptr, i32, i64, ptr }\n");
        out.push_str("%lynx.layout = type { i32, i32, ptr }\n");
        out.push_str("%lynx.itable = type { i32, ptr }\n");
        for (id, def) in self.p.structs.iter().enumerate() {
            let fields: Vec<String> = def.fields.iter().map(|f| self.ty(f.ty)).collect();
            let fields = if fields.is_empty() {
                "i8".to_string()
            } else {
                fields.join(", ")
            };
            writeln!(out, "%s{id} = type {{ {fields} }} ; {}", def.name).unwrap();
        }
        for (id, &value) in self.p.options.iter().enumerate() {
            writeln!(out, "%o{id} = type {{ i1, {} }}", self.ty(value)).unwrap();
        }
        for (id, class) in self.p.classes.iter().enumerate() {
            let mut fields = vec!["%lynx.object".to_string()];
            fields.extend(class.fields.iter().map(|f| self.ty(f.ty)));
            writeln!(
                out,
                "%c{id} = type {{ {} }} ; {}",
                fields.join(", "),
                class.name
            )
            .unwrap();
        }
        out.push_str("@lynx.empty = private unnamed_addr constant [1 x i8] zeroinitializer\n");
        // Where arrays' elements hold pointers (lynx_new_array_of).
        for (id, &element) in self.p.arrays.iter().enumerate() {
            let mut offsets = Vec::new();
            self.pointers(element, 0, &mut offsets);
            if !offsets.is_empty() {
                let (size, _) = self.layout(element);
                Self::layout_constant(&mut out, &format!("@lay.a{id}"), size, &offsets);
            }
        }
        for global in &self.p.globals {
            let init = match &global.init {
                Some(value) => {
                    let value = value.clone();
                    self.constant(&value, global.ty)
                }
                None => self.default(global.ty),
            };
            writeln!(
                out,
                "{} = internal global {} {init}",
                quote(&global.symbol),
                self.ty(global.ty)
            )
            .unwrap();
        }
        self.globals = out;
    }

    /// The address of a function for a vtable: Lynx functions directly, `native` ones
    /// through an adapter with the Lynx convention.
    fn function_ref(&mut self, f: FuncId) -> Result<String> {
        let function = &self.p.functions[f.0 as usize];
        if !function.native {
            return Ok(quote(&function.symbol));
        }
        if let Some(name) = self.thunks.get(&f.0) {
            return Ok(name.clone());
        }
        let name = quote(&format!("thunk.{}", function.symbol));
        self.thunks.insert(f.0, name.clone());
        let params: Vec<String> = function
            .params
            .iter()
            .enumerate()
            .map(|(i, &p)| format!("{} %p{i}", self.ty(function.local_type(p))))
            .collect();
        let mut fg = FnGen::new(self, function, f);
        let args: Vec<(Type, String)> = function
            .params
            .iter()
            .enumerate()
            .map(|(i, &p)| (function.local_type(p), format!("%p{i}")))
            .collect();
        let result = fg.native_call(function, &args)?;
        match result {
            Some(value) => writeln!(fg.body, "  ret {} {value}", fg.g.ty(function.ret)).unwrap(),
            None => fg.body.push_str("  ret void\n"),
        }
        let text = format!(
            "define internal {} {name}({}) #0 {{\nentry:\n{}{}}}\n\n",
            fg.g.ty(function.ret),
            params.join(", "),
            fg.entry,
            fg.body
        );
        self.functions.push_str(&text);
        Ok(name)
    }

    /// Vtables, interface tables, and `lynx_class` records (Architecture §4.1).
    fn class_info(&mut self) -> Result<()> {
        let mut out = String::new();
        for (id, class) in self.p.classes.iter().enumerate() {
            let mut slots = Vec::new();
            for slot in &class.vtable {
                slots.push(match slot {
                    Some(f) => format!("ptr {}", self.function_ref(*f)?),
                    None => "ptr null".to_string(),
                });
            }
            writeln!(
                out,
                "@vt{id} = private unnamed_addr constant [{} x ptr] [{}]",
                slots.len(),
                slots.join(", ")
            )
            .unwrap();
            let mut tables = Vec::new();
            for (index, (interface, methods)) in class.itables.iter().enumerate() {
                let mut slots = Vec::new();
                for slot in methods {
                    slots.push(match slot {
                        Some(f) => format!("ptr {}", self.function_ref(*f)?),
                        None => "ptr null".to_string(),
                    });
                }
                writeln!(
                    out,
                    "@it{id}.{index} = private unnamed_addr constant [{} x ptr] [{}]",
                    slots.len(),
                    slots.join(", ")
                )
                .unwrap();
                tables.push(format!(
                    "%lynx.itable {{ i32 {}, ptr @it{id}.{index} }}",
                    interface.0
                ));
            }
            let itables = if tables.is_empty() {
                "null".to_string()
            } else {
                writeln!(
                    out,
                    "@its{id} = private unnamed_addr constant [{} x %lynx.itable] [{}]",
                    tables.len(),
                    tables.join(", ")
                )
                .unwrap();
                format!("@its{id}")
            };
            let mut parts = vec![(OBJECT_HEADER, 8)];
            parts.extend(class.fields.iter().map(|f| self.layout(f.ty)));
            let (size, _) = compound(&parts);
            // The fields that hold pointers, for the collector.
            let mut offsets = Vec::new();
            let mut offset = OBJECT_HEADER;
            for field in &class.fields {
                let (field_size, align) = self.layout(field.ty);
                offset = offset.next_multiple_of(align);
                self.pointers(field.ty, offset, &mut offsets);
                offset += field_size;
            }
            let layout = if offsets.is_empty() {
                "null".to_string()
            } else {
                Self::layout_constant(&mut out, &format!("@lay.c{id}"), size, &offsets);
                format!("@lay.c{id}")
            };
            let name = self.string(class.name.as_bytes());
            let parent = class
                .parent
                .map_or_else(|| "null".to_string(), |p| format!("@class{}", p.0));
            writeln!(
                out,
                "@class{id} = internal constant %lynx.class {{ %lynx.str {{ ptr {name}, i64 {} }}, ptr {parent}, ptr @vt{id}, ptr {itables}, i32 {}, i64 {size}, ptr {layout} }}",
                class.name.len(),
                tables.len()
            )
            .unwrap();
        }
        self.globals.push_str(&out);
        Ok(())
    }

    /// `lynx_raise` and `lynx_program_main`, which the runtime calls.
    fn entry(&mut self) -> Result<()> {
        // lynx_raise(int32_t kind, lynx_str message): throws lynx:core's exception.
        let lowered = self.t.lower(C::Void, &[C::I32, C::Str]);
        let mut fg = FnGen::synthetic(self);
        let params = fg.c_params(&lowered);
        let (kind, message) = (params[0].clone(), params[1].clone());
        match self_raise(fg.g.p) {
            Some((raise, symbol, ret)) => {
                let _ = raise;
                let ret = fg.g.ty(ret);
                writeln!(
                    fg.body,
                    "  call {ret} {}(i32 {kind}, %lynx.str {message})",
                    quote(&symbol)
                )
                .unwrap();
                fg.body.push_str("  unreachable\n");
            }
            None => {
                fg.runtime_call("lynx_unreachable", &[])?;
                fg.body.push_str("  unreachable\n");
            }
        }
        let text = format!(
            "define void @lynx_raise({}) #0 {{\nentry:\n{}{}}}\n\n",
            fg.c_param_decls(&lowered).join(", "),
            fg.entry,
            fg.body
        );
        self.functions.push_str(&text);

        // void lynx_run_thread(void *thread): the runtime calls it on each new thread.
        let body = match fg_run_thread(self.p) {
            Some(symbol) => format!("  call void {}(ptr %thread)\n  ret void\n", quote(&symbol)),
            None => {
                self.declare_runtime("lynx_unreachable");
                "  call void @\"lynx_unreachable\"()\n  unreachable\n".to_string()
            }
        };
        self.functions.push_str(&format!(
            "define void @lynx_run_thread(ptr %thread) #0 {{\nentry:\n{body}}}\n\n"
        ));

        // int lynx_program_main(int argc, char **argv)
        let mut fg = FnGen::synthetic(self);
        let program = fg.g.p;
        let handler = program.uncaught.map(|_| "top".to_string());
        // The globals that hold pointers are roots for the collector.
        fg.unwind = None;
        for global in &program.globals {
            if fg.g.has_pointers(global.ty) {
                let (size, _) = fg.g.layout(global.ty);
                fg.runtime_call(
                    "lynx_gc_add_roots",
                    &[(C::Ptr, quote(&global.symbol)), (C::I64, size.to_string())],
                )?;
            }
        }
        let args = match &program.entry {
            Some(entry) if entry.takes_args => {
                fg.unwind = None;
                fg.runtime_call(
                    "lynx_args",
                    &[(C::I32, "%argc".into()), (C::Ptr, "%argv".into())],
                )?
            }
            _ => None,
        };
        if handler.is_some() {
            fg.unwind = Some(fg.handler_label(BlockId(u32::MAX)));
        }
        if let Some(init) = program.init {
            let symbol = quote(&program.functions[init.0 as usize].symbol);
            fg.call_or_invoke(&format!("void {symbol}()"), None);
        }
        let mut code = "0".to_string();
        if let Some(entry) = &program.entry {
            let main = &program.functions[entry.func.0 as usize];
            let ret = fg.g.ty(main.ret);
            let args = args.map(|a| format!("ptr {a}")).unwrap_or_default();
            let call = format!("{ret} {}({args})", quote(&main.symbol));
            let result = fg.call_or_invoke(&call, (main.ret != Type::Void).then_some(()));
            if entry.returns_exit_code
                && let Some(result) = result
            {
                code = fg.int_cast(&result, main.ret, Type::I32);
            }
        }
        writeln!(fg.body, "  ret i32 {code}").unwrap();
        if let (Some(_), Some(uncaught)) = (&handler, program.uncaught) {
            fg.unwind = None;
            let label = fg.handler_entry(BlockId(u32::MAX));
            writeln!(fg.body, "{label}:").unwrap();
            let error = fg.runtime_call("lynx_caught", &[])?.expect("a result");
            let symbol = quote(&program.functions[uncaught.0 as usize].symbol);
            writeln!(fg.body, "  call void {symbol}(ptr {error})").unwrap();
            fg.body.push_str("  ret i32 1\n");
        }
        let personality = fg.personality();
        let align = fg.g.function_alignment();
        let text = format!(
            "define i32 @lynx_program_main(i32 %argc, ptr %argv) #0{align}{personality} {{\nentry:\n{}{}}}\n\n",
            fg.entry, fg.body
        );
        self.functions.push_str(&text);
        Ok(())
    }

    fn finish(mut self) -> String {
        let mut out = String::from("; Generated by lynxc. Do not edit.\n\n");
        out.push_str(&self.globals);
        out.push_str(&self.string_defs);
        out.push('\n');
        if self.hash_str {
            out.push_str(HASH_STR);
        }
        out.push_str(&self.functions);
        for decl in self.decls.values() {
            out.push_str(decl);
            out.push('\n');
        }
        // Frame pointers cost a push and a pop per call: kept where the platform ABI asks
        // for them (Apple) and in debug builds, for debuggers and profilers.
        let frame_pointer = if self.t.triple.contains("apple") || self.debug.is_some() {
            "non-leaf"
        } else {
            "none"
        };
        writeln!(
            out,
            "\nattributes #0 = {{ uwtable \"frame-pointer\"=\"{frame_pointer}\" }}"
        )
        .unwrap();
        if !self.aliases.is_empty() {
            writeln!(out, "!{ALIAS_NODES} = !{{!\"lynx\"}}").unwrap();
            for (index, name) in self.aliases.iter().enumerate() {
                let kind = ALIAS_NODES + 1 + 2 * index;
                writeln!(out, "!{kind} = !{{!\"{name}\", !{ALIAS_NODES}, i64 0}}").unwrap();
                writeln!(out, "!{} = !{{!{kind}, !{kind}, i64 0}}", kind + 1).unwrap();
            }
        }
        if let Some(debug) = self.debug.take() {
            out.push_str(&debug.finish(self.t));
        }
        out
    }
}

/// Attributes that keep slow paths out of the functions that call them, which are then small
/// enough to be inlined themselves.
fn out_of_line(f: &Function) -> &'static str {
    // A function without a return may also loop forever, which is not a slow path.
    let reachable = regions(f);
    let throws = f.blocks.iter().enumerate().all(|(b, block)| {
        if reachable[b].is_none() {
            return true;
        }
        let forward = |target: &BlockId| target.0 as usize > b;
        match &block.terminator {
            Terminator::Return(_) => false,
            Terminator::Goto(target) => forward(target),
            Terminator::Branch {
                then, otherwise, ..
            } => forward(then) && forward(otherwise),
            Terminator::Throw(_) | Terminator::Unreachable => true,
        }
    });
    if throws && !f.blocks.is_empty() {
        " cold noinline noreturn"
    } else if f
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .any(|inst| matches!(inst, Inst::ArrayCopy { .. }))
    {
        // The copy costs far more than the call: `List.grow`, `insert`, and `removeAt`.
        " noinline"
    } else {
        ""
    }
}

/// The symbol of lynx:threading's `__runThread`, when the program uses threads.
fn fg_run_thread(program: &Program) -> Option<String> {
    program
        .run_thread
        .map(|f| program.functions[f.0 as usize].symbol.clone())
}

/// The program's `__raise`: its id, symbol, and return type.
fn self_raise(program: &Program) -> Option<(FuncId, String, Type)> {
    program.raise.map(|raise| {
        let f = &program.functions[raise.0 as usize];
        (raise, f.symbol.clone(), f.ret)
    })
}

/// FNV-1a over a string's bytes, the same as `lynx_hash_str` in the runtime.
const HASH_STR: &str = "define internal i32 @lynx.hash.str(%lynx.str %s) {
entry:
  %data = extractvalue %lynx.str %s, 0
  %len = extractvalue %lynx.str %s, 1
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %next, %body ]
  %h = phi i32 [ -2128831035, %entry ], [ %h2, %body ]
  %done = icmp sge i64 %i, %len
  br i1 %done, label %exit, label %body
body:
  %p = getelementptr i8, ptr %data, i64 %i
  %b = load i8, ptr %p
  %bz = zext i8 %b to i32
  %h1 = xor i32 %h, %bz
  %h2 = mul i32 %h1, 16777619
  %next = add i64 %i, 1
  br label %loop
exit:
  ret i32 %h
}

";

/// C's layout of a struct with these members.
fn compound(parts: &[(u64, u64)]) -> (u64, u64) {
    let mut offset: u64 = 0;
    let mut align: u64 = 1;
    for &(size, a) in parts {
        offset = offset.next_multiple_of(a);
        offset += size;
        align = align.max(a);
    }
    (offset.next_multiple_of(align), align)
}

fn width(ty: Type) -> u32 {
    match ty {
        Type::Bool => 1,
        Type::I8 | Type::U8 => 8,
        Type::I16 | Type::U16 => 16,
        Type::I32 | Type::U32 | Type::Char | Type::Enum(_) => 32,
        _ => 64,
    }
}

fn signed(ty: Type) -> bool {
    matches!(
        ty,
        Type::I8 | Type::I16 | Type::I32 | Type::I64 | Type::Enum(_)
    )
}

/// An integer constant, written as the signed value of its bits.
fn int_constant(v: i128, ty: Type) -> String {
    let bits = width(ty);
    if ty == Type::Bool {
        return (v != 0).to_string();
    }
    let v = v as i64;
    let shift = 64 - bits;
    ((v << shift) >> shift).to_string()
}

/// One function's code.
struct FnGen<'g, 'a> {
    g: &'g mut Gen<'a>,
    f: Option<&'a Function>,
    id: Option<FuncId>,
    /// Allocas and other code that must run first.
    entry: String,
    body: String,
    tmp: u32,
    label: u32,
    /// Where calls unwind to: the innermost `try` region's handler entry.
    unwind: Option<String>,
    invokes: bool,
    /// Scratch slots for strings passed by reference.
    str_slots: u32,
    /// Handlers that need landing pads.
    handlers: Vec<BlockId>,
    /// The source span of the instruction being emitted, for debug locations.
    location: String,
    /// The block and index of the instruction being emitted, to look up the optimizer's
    /// facts about it.
    at: (BlockId, u32),
}

impl<'g, 'a> FnGen<'g, 'a> {
    fn new(g: &'g mut Gen<'a>, f: &'a Function, id: FuncId) -> Self {
        FnGen {
            g,
            f: Some(f),
            id: Some(id),
            entry: String::new(),
            body: String::new(),
            tmp: 0,
            label: 0,
            unwind: None,
            invokes: false,
            str_slots: 0,
            handlers: Vec::new(),
            location: String::new(),
            at: (BlockId(0), 0),
        }
    }

    fn synthetic(g: &'g mut Gen<'a>) -> Self {
        FnGen {
            g,
            f: None,
            id: None,
            entry: String::new(),
            body: String::new(),
            tmp: 0,
            label: 0,
            unwind: None,
            invokes: false,
            str_slots: 0,
            handlers: Vec::new(),
            location: String::new(),
            at: (BlockId(0), 0),
        }
    }

    fn f(&self) -> &'a Function {
        self.f.expect("a Lynx function")
    }

    fn tmp(&mut self) -> String {
        self.tmp += 1;
        format!("%t{}", self.tmp)
    }

    fn label(&mut self) -> String {
        self.label += 1;
        format!("x{}", self.label)
    }

    /// Appends an instruction, with the current debug location.
    fn line(&mut self, text: &str) {
        writeln!(self.body, "  {text}{}", self.location).unwrap();
    }

    fn start(&mut self, label: &str) {
        writeln!(self.body, "{label}:").unwrap();
    }

    fn ty(&self, local: LocalId) -> Type {
        self.f().local_type(local)
    }

    fn get(&mut self, local: LocalId) -> String {
        let ty = self.g.ty(self.ty(local));
        let t = self.tmp();
        self.line(&format!("{t} = load {ty}, ptr %l{}", local.0));
        t
    }

    fn set(&mut self, local: LocalId, value: &str) {
        let ty = self.g.ty(self.ty(local));
        self.line(&format!("store {ty} {value}, ptr %l{}", local.0));
    }

    fn personality(&self) -> String {
        // Landing pads need one even when no call in their region can throw.
        if !self.invokes && self.handlers.is_empty() {
            return String::new();
        }
        match self.g.t.eh {
            Eh::Seh => " personality ptr @__C_specific_handler".into(),
            Eh::Itanium => " personality ptr @lynx_personality".into(),
        }
    }

    /// The label calls inside a handler's region unwind to.
    fn handler_label(&mut self, handler: BlockId) -> String {
        if !self.handlers.contains(&handler) {
            self.handlers.push(handler);
        }
        let name = handler_name(handler);
        match self.g.t.eh {
            Eh::Seh => format!("cs.{name}"),
            Eh::Itanium => format!("lp.{name}"),
        }
    }

    /// Emits the landing pad of a handler and returns the label where the handler's own
    /// code continues.
    fn handler_entry(&mut self, handler: BlockId) -> String {
        let name = handler_name(handler);
        match self.g.t.eh {
            Eh::Seh => {
                self.g
                    .declare("lynx_seh_filter", "declare i32 @lynx_seh_filter(ptr, ptr)");
                self.g.declare(
                    "__C_specific_handler",
                    "declare i32 @__C_specific_handler(...)",
                );
                writeln!(
                    self.body,
                    "cs.{name}:\n  %csv.{name} = catchswitch within none [label %cp.{name}] unwind to caller\ncp.{name}:\n  %cpv.{name} = catchpad within %csv.{name} [ptr @lynx_seh_filter]\n  catchret from %cpv.{name} to label %caught.{name}"
                )
                .unwrap();
                format!("caught.{name}")
            }
            Eh::Itanium => {
                self.g
                    .declare("lynx_personality", "declare i32 @lynx_personality(...)");
                writeln!(
                    self.body,
                    "lp.{name}:\n  %lpv.{name} = landingpad {{ ptr, i32 }} catch ptr null\n  br label %caught.{name}"
                )
                .unwrap();
                format!("caught.{name}")
            }
        }
    }

    /// A call, or an invoke inside a `try` region. `call` is `ret callee(args)`; the
    /// result is returned when `want` is set.
    fn call_or_invoke(&mut self, call: &str, want: Option<()>) -> Option<String> {
        let result = want.map(|()| self.tmp());
        let assign = result
            .as_ref()
            .map(|r| format!("{r} = "))
            .unwrap_or_default();
        match self.unwind.clone() {
            Some(unwind) => {
                self.invokes = true;
                let next = self.label();
                self.line(&format!(
                    "{assign}invoke {call} to label %{next} unwind label %{unwind}"
                ));
                self.start(&next);
            }
            None => self.line(&format!("{assign}call {call}")),
        }
        result
    }

    /// Converts an internal string value for a C argument, returning the argument text.
    fn c_arg(&mut self, arg: &Arg, value: &str) -> Vec<String> {
        match arg {
            Arg::Direct(c) => vec![format!("{}{} {value}", c.internal(), extension(*c))],
            Arg::StrByRef | Arg::StrByVal => {
                self.str_slots += 1;
                let slot = format!("%ss{}", self.str_slots);
                writeln!(self.entry, "  {slot} = alloca %lynx.str, align 8").unwrap();
                self.line(&format!("store %lynx.str {value}, ptr {slot}"));
                if *arg == Arg::StrByVal {
                    vec![format!("ptr byval(%lynx.str) align 8 {slot}")]
                } else {
                    vec![format!("ptr {slot}")]
                }
            }
            Arg::StrSplit => {
                let (data, len) = (self.tmp(), self.tmp());
                self.line(&format!("{data} = extractvalue %lynx.str {value}, 0"));
                self.line(&format!("{len} = extractvalue %lynx.str {value}, 1"));
                vec![format!("ptr {data}"), format!("i64 {len}")]
            }
            Arg::StrArray => {
                let (data, int, len, a, b) =
                    (self.tmp(), self.tmp(), self.tmp(), self.tmp(), self.tmp());
                self.line(&format!("{data} = extractvalue %lynx.str {value}, 0"));
                self.line(&format!("{int} = ptrtoint ptr {data} to i64"));
                self.line(&format!("{len} = extractvalue %lynx.str {value}, 1"));
                self.line(&format!("{a} = insertvalue [2 x i64] poison, i64 {int}, 0"));
                self.line(&format!("{b} = insertvalue [2 x i64] {a}, i64 {len}, 1"));
                vec![format!("[2 x i64] {b}")]
            }
        }
    }

    /// A call to a C function; the result as an internal value.
    fn c_call(
        &mut self,
        name: &str,
        lowered: &Lowered,
        args: &[String],
        noreturn: bool,
        nothrow: bool,
    ) -> Option<String> {
        let mut texts = Vec::new();
        let mut sret = None;
        if lowered.ret == Ret::StrSret {
            self.str_slots += 1;
            let slot = format!("%ss{}", self.str_slots);
            writeln!(self.entry, "  {slot} = alloca %lynx.str, align 8").unwrap();
            texts.push(format!("ptr sret(%lynx.str) align 8 {slot}"));
            sret = Some(slot);
        }
        for (arg, value) in lowered.args.iter().zip(args) {
            texts.extend(self.c_arg(arg, value));
        }
        let call = format!(
            "{} {}({})",
            lowered.ret_type(),
            quote(name),
            texts.join(", ")
        );
        let wants = !matches!(lowered.ret, Ret::Direct(C::Void) | Ret::StrSret);
        let saved = self.unwind.take();
        if !nothrow {
            self.unwind.clone_from(&saved);
        }
        let raw = self.call_or_invoke(&call, wants.then_some(()));
        self.unwind = saved;
        if noreturn {
            self.line("unreachable");
            let dead = self.label();
            self.start(&dead);
            return None;
        }
        match &lowered.ret {
            Ret::Direct(C::Void) => None,
            Ret::Direct(_) => raw,
            Ret::StrSret => {
                let slot = sret.expect("a slot");
                let t = self.tmp();
                self.line(&format!("{t} = load %lynx.str, ptr {slot}"));
                Some(t)
            }
            Ret::StrPair => {
                let raw = raw.expect("a result");
                let (data, len, a, b) = (self.tmp(), self.tmp(), self.tmp(), self.tmp());
                self.line(&format!("{data} = extractvalue {{ ptr, i64 }} {raw}, 0"));
                self.line(&format!("{len} = extractvalue {{ ptr, i64 }} {raw}, 1"));
                self.line(&format!(
                    "{a} = insertvalue %lynx.str poison, ptr {data}, 0"
                ));
                self.line(&format!("{b} = insertvalue %lynx.str {a}, i64 {len}, 1"));
                Some(b)
            }
            Ret::StrArray => {
                let raw = raw.expect("a result");
                let (int, data, len, a, b) =
                    (self.tmp(), self.tmp(), self.tmp(), self.tmp(), self.tmp());
                self.line(&format!("{int} = extractvalue [2 x i64] {raw}, 0"));
                self.line(&format!("{data} = inttoptr i64 {int} to ptr"));
                self.line(&format!("{len} = extractvalue [2 x i64] {raw}, 1"));
                self.line(&format!(
                    "{a} = insertvalue %lynx.str poison, ptr {data}, 0"
                ));
                self.line(&format!("{b} = insertvalue %lynx.str {a}, i64 {len}, 1"));
                Some(b)
            }
        }
    }

    /// A call to a runtime function with internal values (each with its C type).
    fn runtime_call(&mut self, name: &str, args: &[(C, String)]) -> Result<Option<String>> {
        let (ret, params) = self.g.declare_runtime(name);
        let lowered = self.g.t.lower(ret, params);
        let values: Vec<String> = args.iter().map(|(_, v)| v.clone()).collect();
        Ok(self.c_call(
            name,
            &lowered,
            &values,
            NORETURN.contains(&name),
            NOTHROW.contains(&name),
        ))
    }

    /// A call to a `native` function.
    fn native_call(
        &mut self,
        callee: &Function,
        args: &[(Type, String)],
    ) -> Result<Option<String>> {
        let unsupported = |ty: Type| {
            format!(
                "`native` function {} takes or returns {}, which the LLVM backend cannot pass to C",
                callee.name,
                self.g.p.type_name(ty)
            )
        };
        let ret = C::of(callee.ret).ok_or_else(|| unsupported(callee.ret))?;
        let mut params = Vec::new();
        for (ty, _) in args {
            params.push(C::of(*ty).ok_or_else(|| unsupported(*ty))?);
        }
        let lowered = self.g.t.lower(ret, &params);
        self.g.declare_c(&callee.symbol, &lowered, false);
        let values: Vec<String> = args.iter().map(|(_, v)| v.clone()).collect();
        Ok(self.c_call(&callee.symbol, &lowered, &values, false, false))
    }

    /// The parameters of a C-convention definition, as internal values.
    fn c_params(&mut self, lowered: &Lowered) -> Vec<String> {
        let mut values = Vec::new();
        for (i, arg) in lowered.args.iter().enumerate() {
            let value = match arg {
                Arg::Direct(_) => format!("%a{i}"),
                Arg::StrByRef | Arg::StrByVal => {
                    let t = self.tmp();
                    writeln!(self.entry, "  {t} = load %lynx.str, ptr %a{i}").unwrap();
                    t
                }
                Arg::StrSplit => {
                    let (a, b) = (self.tmp(), self.tmp());
                    writeln!(
                        self.entry,
                        "  {a} = insertvalue %lynx.str poison, ptr %a{i}, 0\n  {b} = insertvalue %lynx.str {a}, i64 %a{i}.len, 1"
                    )
                    .unwrap();
                    b
                }
                Arg::StrArray => {
                    let (int, data, len, a, b) =
                        (self.tmp(), self.tmp(), self.tmp(), self.tmp(), self.tmp());
                    writeln!(
                        self.entry,
                        "  {int} = extractvalue [2 x i64] %a{i}, 0\n  {data} = inttoptr i64 {int} to ptr\n  {len} = extractvalue [2 x i64] %a{i}, 1\n  {a} = insertvalue %lynx.str poison, ptr {data}, 0\n  {b} = insertvalue %lynx.str {a}, i64 {len}, 1"
                    )
                    .unwrap();
                    b
                }
            };
            values.push(value);
        }
        values
    }

    fn c_param_decls(&self, lowered: &Lowered) -> Vec<String> {
        let mut out = Vec::new();
        for (i, arg) in lowered.args.iter().enumerate() {
            match arg {
                Arg::Direct(c) => out.push(format!("{}{} %a{i}", c.internal(), extension(*c))),
                Arg::StrByRef => out.push(format!("ptr %a{i}")),
                Arg::StrByVal => out.push(format!("ptr byval(%lynx.str) align 8 %a{i}")),
                Arg::StrSplit => {
                    out.push(format!("ptr %a{i}"));
                    out.push(format!("i64 %a{i}.len"));
                }
                Arg::StrArray => out.push(format!("[2 x i64] %a{i}")),
            }
        }
        out
    }

    /// Calls a runtime function that stops the program with an exception.
    fn fail(&mut self, name: &str, args: &[(C, String)]) -> Result<()> {
        self.runtime_call(name, args)?;
        Ok(())
    }

    /// `if (cond) fail(...)`: continues in a new block where `cond` is false.
    fn fail_if(&mut self, cond: &str, name: &str, args: &[(C, String)]) -> Result<()> {
        let (bad, good) = (self.label(), self.label());
        self.line(&format!("br i1 {cond}, label %{bad}, label %{good}"));
        self.start(&bad);
        self.fail(name, args)?;
        // `fail` left an unreachable block open; close it.
        self.line("unreachable");
        self.start(&good);
        Ok(())
    }

    /// A new object on the heap. When it is small, the code takes the first of the thread's
    /// free cells (`lynx_gc_cells` in runtime/src/lynx_gc.c), and calls the runtime only
    /// when there is none.
    fn new_object(&mut self, dst: LocalId, class: ClassId) -> Result<()> {
        let mut parts = vec![(OBJECT_HEADER, 8)];
        let fields = &self.g.p.classes[class.0 as usize].fields;
        parts.extend(fields.iter().map(|f| self.g.layout(f.ty)));
        let (size, _) = compound(&parts);
        let cell = (size + GC_HEADER).next_multiple_of(16);
        let info = format!("@class{}", class.0);
        // Without optimizations, a call is smaller and as fast.
        if cell > INLINE_CELL_MAX || !self.g.thread_locals || self.g.debug.is_some() {
            let object = self.runtime_call("lynx_new", &[(C::Ptr, info)])?;
            self.set(dst, &object.expect("an object"));
            return Ok(());
        }
        self.g.declare(
            "lynx_gc_cells",
            &format!("@lynx_gc_cells = external thread_local global [{GC_CLASSES} x ptr]"),
        );
        self.intrinsic("llvm.expect.i1", "declare i1 @llvm.expect.i1(i1, i1)");
        self.intrinsic(
            "llvm.memset.p0.i64",
            "declare void @llvm.memset.p0.i64(ptr, i8, i64, i1)",
        );
        let (list, header, none, expected) = (self.tmp(), self.tmp(), self.tmp(), self.tmp());
        let (slow, fast, done) = (self.label(), self.label(), self.label());
        let alias = self.g.alias("cells");
        self.line(&format!(
            "{list} = getelementptr [{GC_CLASSES} x ptr], ptr @lynx_gc_cells, i64 0, i64 {}",
            cell / 16 - 1
        ));
        self.line(&format!("{header} = load ptr, ptr {list}{alias}"));
        self.line(&format!("{none} = icmp eq ptr {header}, null"));
        self.line(&format!(
            "{expected} = call i1 @llvm.expect.i1(i1 {none}, i1 false)"
        ));
        self.line(&format!("br i1 {expected}, label %{slow}, label %{fast}"));
        self.start(&fast);
        let (object, next) = (self.tmp(), self.tmp());
        self.line(&format!(
            "{object} = getelementptr i8, ptr {header}, i64 {GC_HEADER}"
        ));
        self.line(&format!("{next} = load ptr, ptr {object}"));
        self.line(&format!("store ptr {next}, ptr {list}{alias}"));
        self.line(&format!(
            "call void @llvm.memset.p0.i64(ptr align 8 {object}, i8 0, i64 {size}, i1 false)"
        ));
        self.line(&format!("store ptr {info}, ptr {object}"));
        // The collector may stop the thread anywhere, and sees the cell once it has its kind.
        self.line("fence syncscope(\"singlethread\") seq_cst");
        self.line(&format!("store i64 {GC_OBJECT}, ptr {header}"));
        self.set(dst, &object);
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        let object = self.runtime_call("lynx_new", &[(C::Ptr, info)])?;
        self.set(dst, &object.expect("an object"));
        self.line(&format!("br label %{done}"));
        self.start(&done);
        Ok(())
    }

    /// The collector's write barrier, before a pointer is stored into `object`: an old
    /// object that is not remembered yet (its header's byte `BARRIER_OFFSET` is set) goes
    /// into the remembered set first. With the stored value known, the runtime may see that
    /// the collector does not need that (`lynx_gc_store`). Objects on the stack have a zeroed header room.
    ///
    /// A collection can stop the thread between this and the store, and then finds the value
    /// in a register or on the stack. So the value has to be loaded before the byte is read:
    /// LLVM would swap two loads that do not depend on each other, and did on ARM64.
    fn barrier(&mut self, object: &str, value: &str, ty: Type) -> Result<()> {
        let pointer = match ty {
            Type::Object | Type::Array(_) => Some(value.to_string()),
            Type::Str => {
                let text = self.tmp();
                self.line(&format!("{text} = extractvalue %lynx.str {value}, 0"));
                Some(text)
            }
            _ => None,
        };
        // Where LLVM sees that the object is on the stack, this disappears with the rest of the
        // barrier. Elsewhere `is.constant` is false, and nothing reads the byte.
        let (mark, value_of, on_stack) = (self.tmp(), self.tmp(), self.tmp());
        let alias = self.g.alias("stack");
        self.line(&format!(
            "{mark} = getelementptr i8, ptr {object}, i64 {STACK_OFFSET}"
        ));
        self.line(&format!("{value_of} = load i8, ptr {mark}{alias}"));
        self.line(&format!("{on_stack} = icmp eq i8 {value_of}, 1"));
        self.intrinsic("llvm.is.constant.i1", "declare i1 @llvm.is.constant.i1(i1)");
        let (known, skip) = (self.tmp(), self.tmp());
        self.line(&format!(
            "{known} = call i1 @llvm.is.constant.i1(i1 {on_stack})"
        ));
        self.line(&format!("{skip} = and i1 {known}, {on_stack}"));
        let (heap, remember, stored) = (self.label(), self.label(), self.label());
        self.line(&format!("br i1 {skip}, label %{stored}, label %{heap}"));
        self.start(&heap);
        let (byte, flag, old) = (self.tmp(), self.tmp(), self.tmp());
        self.line(&format!(
            "{byte} = getelementptr i8, ptr {object}, i64 {BARRIER_OFFSET}"
        ));
        let alias = self.g.alias("barrier");
        // An ordinary load for the processor. For LLVM it is one that no other load may cross,
        // but that it can still remove for an object that stays on the stack.
        self.line(&format!(
            "{flag} = load atomic i8, ptr {byte} monotonic, align 1{alias}"
        ));
        self.line(&format!("{old} = icmp ne i8 {flag}, 0"));
        self.intrinsic("llvm.expect.i1", "declare i1 @llvm.expect.i1(i1, i1)");
        let expected = self.tmp();
        self.line(&format!(
            "{expected} = call i1 @llvm.expect.i1(i1 {old}, i1 false)"
        ));
        self.line(&format!(
            "br i1 {expected}, label %{remember}, label %{stored}"
        ));
        self.start(&remember);
        let object = (C::Ptr, object.to_string());
        match pointer {
            Some(value) => self.runtime_call("lynx_gc_store", &[object, (C::Ptr, value)])?,
            None => self.runtime_call("lynx_gc_remember", &[object])?,
        };
        self.line(&format!("br label %{stored}"));
        self.start(&stored);
        Ok(())
    }

    fn int_cast(&mut self, value: &str, from: Type, to: Type) -> String {
        let (wf, wt) = (width(from), width(to));
        let (tf, tt) = (self.g.ty(from), self.g.ty(to));
        if wf == wt {
            return value.to_string();
        }
        let t = self.tmp();
        let op = if wf > wt {
            "trunc"
        } else if signed(from) {
            "sext"
        } else {
            "zext"
        };
        self.line(&format!("{t} = {op} {tf} {value} to {tt}"));
        t
    }

    fn intrinsic(&mut self, name: &str, decl: &str) {
        self.g.declare(name, decl);
    }

    fn emit(mut self) -> Result<()> {
        let f = self.f();
        let id = self.id.expect("a Lynx function");
        // Locals, each in a stack slot with its type's default value.
        for (index, local) in f.locals.iter().enumerate() {
            if local.ty == Type::Void {
                continue;
            }
            let ty = self.g.ty(local.ty);
            writeln!(self.entry, "  %l{index} = alloca {ty}").unwrap();
            let value = match f.params.iter().position(|&p| p.0 as usize == index) {
                Some(i) => format!("%p{i}"),
                None => self.g.default(local.ty),
            };
            writeln!(self.entry, "  store {ty} {value}, ptr %l{index}").unwrap();
        }
        let traces = self.g.p.traces;
        let regions = regions(f);
        // One slot per handler, which an `async` state machine may enter in several places.
        let mut marked = std::collections::BTreeSet::new();
        for (block, stack) in regions.iter().enumerate() {
            if stack.is_some() {
                for inst in &f.blocks[block].insts {
                    if let Inst::TryEnter { handler } = inst
                        && traces
                        && marked.insert(handler.0)
                    {
                        writeln!(self.entry, "  %trace.{} = alloca i32", handler.0).unwrap();
                    }
                }
            }
        }
        if let Some(debug) = self.g.debug.as_mut() {
            self.location = debug.function_location(id, f);
            let variables = debug.variables(id, f);
            self.entry.push_str(&variables);
        }
        if traces {
            let name = self.g.string(f.name.as_bytes());
            self.runtime_call("lynx_trace_push", &[(C::Ptr, name)])?;
        }
        self.line("br label %bb0");
        for (block, stack) in regions.iter().enumerate() {
            let Some(stack) = stack else { continue };
            let mut stack = stack.clone();
            self.start(&format!("bb{block}"));
            let insts = &f.blocks[block].insts;
            for (index, inst) in insts.iter().enumerate() {
                self.unwind = stack.last().map(|&h| self.handler_label(h));
                if let Some(debug) = self.g.debug.as_mut() {
                    self.location = debug.location(id, f, block, index);
                }
                match inst {
                    Inst::TryEnter { handler } => {
                        if traces {
                            let mark = self.runtime_call("lynx_trace_mark", &[])?.expect("a mark");
                            self.line(&format!("store i32 {mark}, ptr %trace.{}", handler.0));
                        }
                        stack.push(*handler);
                    }
                    Inst::TryExit => {
                        stack.pop();
                    }
                    other => {
                        self.at = (BlockId(block as u32), index as u32);
                        self.inst(other)?
                    }
                }
            }
            self.unwind = stack.last().map(|&h| self.handler_label(h));
            if let Some(debug) = self.g.debug.as_mut() {
                self.location = debug.location(id, f, block, insts.len());
            }
            self.terminator(&f.blocks[block].terminator)?;
        }
        // Each handler's landing pad, which restores the trace depth and enters the handler.
        let mut index = 0;
        while index < self.handlers.len() {
            let handler = self.handlers[index];
            index += 1;
            self.unwind = None;
            let label = self.handler_entry(handler);
            self.start(&label);
            if traces {
                let mark = self.tmp();
                self.line(&format!("{mark} = load i32, ptr %trace.{}", handler.0));
                self.runtime_call("lynx_trace_reset", &[(C::I32, mark)])?;
            }
            self.line(&format!("br label %bb{}", handler.0));
        }
        let params: Vec<String> = f
            .params
            .iter()
            .enumerate()
            .map(|(i, &p)| format!("{} %p{i}", self.g.ty(f.local_type(p))))
            .collect();
        let personality = self.personality();
        let subprogram = self
            .g
            .debug
            .as_ref()
            .map(|d| d.subprogram_ref(id))
            .unwrap_or_default();
        let align = self.g.function_alignment();
        let text = format!(
            "define internal {} {}({}){} #0{align}{personality}{subprogram} {{\nentry:\n{}{}}}\n\n",
            self.g.ty(f.ret),
            quote(&f.symbol),
            params.join(", "),
            out_of_line(f),
            self.entry,
            self.body
        );
        self.g.functions.push_str(&text);
        Ok(())
    }

    fn terminator(&mut self, terminator: &Terminator) -> Result<()> {
        let traces = self.g.p.traces;
        match terminator {
            Terminator::Goto(target) => self.line(&format!("br label %bb{}", target.0)),
            Terminator::Branch {
                cond,
                then,
                otherwise,
            } => {
                let c = self.get(*cond);
                self.line(&format!(
                    "br i1 {c}, label %bb{}, label %bb{}",
                    then.0, otherwise.0
                ));
            }
            Terminator::Return(value) => {
                let value = value.map(|v| (self.ty(v), self.get(v)));
                if traces {
                    self.runtime_call("lynx_trace_pop", &[])?;
                }
                match value {
                    Some((ty, v)) => {
                        let ty = self.g.ty(ty);
                        self.line(&format!("ret {ty} {v}"));
                    }
                    None => self.line("ret void"),
                }
            }
            Terminator::Throw(value) => {
                let v = self.get(*value);
                self.runtime_call("lynx_throw", &[(C::Ptr, v)])?;
                self.line("unreachable");
            }
            Terminator::Unreachable => {
                self.runtime_call("lynx_unreachable", &[])?;
                self.line("unreachable");
            }
        }
        Ok(())
    }

    fn inst(&mut self, inst: &Inst) -> Result<()> {
        match inst {
            Inst::Const { dst, value } => {
                let v = self.g.constant(value, self.ty(*dst));
                self.set(*dst, &v);
            }
            Inst::Copy { dst, src } => {
                let v = self.get(*src);
                self.set(*dst, &v);
            }
            Inst::Unary {
                dst,
                op,
                src,
                overflow,
            } => {
                let t = self.ty(*src);
                let ty = self.g.ty(t);
                let x = self.get(*src);
                let r = self.tmp();
                match op {
                    UnOp::Neg if t.is_float() => self.line(&format!("{r} = fneg {ty} {x}")),
                    UnOp::Neg => match overflow {
                        Overflow::Wrap => self.line(&format!("{r} = sub {ty} 0, {x}")),
                        Overflow::Trap => {
                            let v = self.overflow_op("ssub", t, "0", &x)?;
                            self.set(*dst, &v);
                            return Ok(());
                        }
                    },
                    UnOp::Not => self.line(&format!("{r} = xor i1 {x}, true")),
                    UnOp::BitNot => self.line(&format!("{r} = xor {ty} {x}, -1")),
                }
                self.set(*dst, &r);
            }
            Inst::Binary {
                dst,
                op,
                lhs,
                rhs,
                overflow,
            } => self.binary(*dst, *op, *lhs, *rhs, *overflow)?,
            Inst::Convert { dst, src } => self.convert(*dst, *src)?,
            Inst::ToString { dst, src } => {
                let t = self.ty(*src);
                let x = self.get(*src);
                let r = match t {
                    Type::Str => Some(x),
                    Type::Bool => self.runtime_call("lynx_str_from_bool", &[(C::Bool, x)])?,
                    Type::Char => self.runtime_call("lynx_str_from_char", &[(C::I32, x)])?,
                    Type::F32 => self.runtime_call("lynx_str_from_f32", &[(C::F32, x)])?,
                    Type::F64 => self.runtime_call("lynx_str_from_f64", &[(C::F64, x)])?,
                    t if t.int().is_some_and(|(_, s)| s) => {
                        let wide = self.int_cast(&x, t, Type::I64);
                        self.runtime_call("lynx_str_from_i64", &[(C::I64, wide)])?
                    }
                    t => {
                        // Unsigned values, and enums as C converts them: widened by sign.
                        let wide = self.int_cast(&x, t, Type::U64);
                        self.runtime_call("lynx_str_from_u64", &[(C::I64, wide)])?
                    }
                };
                self.set(*dst, &r.expect("a string"));
            }
            Inst::Concat { dst, lhs, rhs } => {
                let (a, b) = (self.get(*lhs), self.get(*rhs));
                let r = self.runtime_call("lynx_str_concat", &[(C::Str, a), (C::Str, b)])?;
                self.set(*dst, &r.expect("a string"));
            }
            Inst::StrOp { dst, op, args } => {
                let mut values = Vec::new();
                for (i, &arg) in args.iter().enumerate() {
                    let c = if i == 0 {
                        C::Str
                    } else {
                        C::of(op.params()[i - 1]).expect("simple")
                    };
                    values.push((c, self.get(arg)));
                }
                let name = format!("lynx_str_{}", op.name());
                let r = self.runtime_call(&name, &values)?;
                self.set(*dst, &r.expect("a result"));
            }
            Inst::Print {
                src,
                newline,
                error,
            } => match src {
                Some(src) => {
                    let v = self.get(*src);
                    let name = if *error {
                        "lynx_eprintln"
                    } else if *newline {
                        "lynx_println"
                    } else {
                        "lynx_print"
                    };
                    self.runtime_call(name, &[(C::Str, v)])?;
                }
                None => {
                    self.runtime_call("lynx_println_empty", &[])?;
                }
            },
            Inst::Call { dst, func, args } => {
                let callee = &self.g.p.functions[func.0 as usize];
                let mut values = Vec::new();
                for &arg in args {
                    values.push((self.ty(arg), self.get(arg)));
                }
                let result = if callee.native {
                    self.native_call(callee, &values)?
                } else {
                    let texts: Vec<String> = values
                        .iter()
                        .map(|(t, v)| format!("{} {v}", self.g.ty(*t)))
                        .collect();
                    let call = format!(
                        "{} {}({})",
                        self.g.ty(callee.ret),
                        quote(&callee.symbol),
                        texts.join(", ")
                    );
                    self.call_or_invoke(&call, (callee.ret != Type::Void).then_some(()))
                };
                if let (Some(dst), Some(result)) = (dst, result) {
                    self.set(*dst, &result);
                }
            }
            Inst::LoadGlobal { dst, global } => {
                let g = &self.g.p.globals[global.0 as usize];
                let (ty, name) = (self.g.ty(g.ty), quote(&g.symbol));
                let t = self.tmp();
                self.line(&format!("{t} = load {ty}, ptr {name}"));
                self.set(*dst, &t);
            }
            Inst::StoreGlobal { global, src } => {
                let g = &self.g.p.globals[global.0 as usize];
                let (ty, name) = (self.g.ty(g.ty), quote(&g.symbol));
                let v = self.get(*src);
                self.line(&format!("store {ty} {v}, ptr {name}"));
            }
            Inst::Struct { dst, fields } => {
                let ty = self.g.ty(self.ty(*dst));
                if fields.is_empty() {
                    self.set(*dst, "zeroinitializer");
                } else {
                    let mut value = "poison".to_string();
                    for (i, &field) in fields.iter().enumerate() {
                        let fty = self.g.ty(self.ty(field));
                        let v = self.get(field);
                        let t = self.tmp();
                        self.line(&format!("{t} = insertvalue {ty} {value}, {fty} {v}, {i}"));
                        value = t;
                    }
                    self.set(*dst, &value);
                }
            }
            Inst::Field { dst, src, field } => {
                let sty = self.g.ty(self.ty(*src));
                let fty = self.g.ty(self.ty(*dst));
                let (p, t) = (self.tmp(), self.tmp());
                self.line(&format!(
                    "{p} = getelementptr {sty}, ptr %l{}, i32 0, i32 {field}",
                    src.0
                ));
                self.line(&format!("{t} = load {fty}, ptr {p}"));
                self.set(*dst, &t);
            }
            Inst::SetField { dst, field, src } => {
                let sty = self.g.ty(self.ty(*dst));
                let fty = self.g.ty(self.ty(*src));
                let v = self.get(*src);
                let p = self.tmp();
                self.line(&format!(
                    "{p} = getelementptr {sty}, ptr %l{}, i32 0, i32 {field}",
                    dst.0
                ));
                self.line(&format!("store {fty} {v}, ptr {p}"));
            }
            Inst::New { dst, class } => {
                let on_stack = self
                    .id
                    .is_some_and(|id| self.g.p.facts.stack.contains(&(id, *dst)));
                if on_stack {
                    // Escape analysis: a slot in the frame, with room before the object for a
                    // collector's header, zeroed each time the `new` runs.
                    let slot = format!("%stack{}", dst.0);
                    writeln!(
                        self.entry,
                        "  {slot} = alloca <{{ [2 x i64], %c{} }}>, align 16",
                        class.0
                    )
                    .unwrap();
                    self.line(&format!(
                        "store <{{ [2 x i64], %c{} }}> zeroinitializer, ptr {slot}",
                        class.0
                    ));
                    let object = self.tmp();
                    self.line(&format!(
                        "{object} = getelementptr <{{ [2 x i64], %c{} }}>, ptr {slot}, i32 0, i32 1",
                        class.0
                    ));
                    self.line(&format!("store ptr @class{}, ptr {object}", class.0));
                    let (mark, alias) = (self.tmp(), self.g.alias("stack"));
                    self.line(&format!(
                        "{mark} = getelementptr i8, ptr {object}, i64 {STACK_OFFSET}"
                    ));
                    self.line(&format!("store i8 1, ptr {mark}{alias}"));
                    self.set(*dst, &object);
                } else {
                    self.new_object(*dst, *class)?;
                }
            }
            Inst::GetField {
                dst,
                object,
                class,
                field,
            } => {
                let o = self.get(*object);
                let fty = self.g.ty(self.ty(*dst));
                let (p, t) = (self.tmp(), self.tmp());
                self.line(&format!(
                    "{p} = getelementptr %c{}, ptr {o}, i32 0, i32 {}",
                    class.0,
                    field + 1
                ));
                let alias = self.g.field_alias(*class, *field);
                self.line(&format!("{t} = load {fty}, ptr {p}{alias}"));
                self.set(*dst, &t);
            }
            Inst::PutField {
                object,
                class,
                field,
                src,
            } => {
                let o = self.get(*object);
                let fty = self.g.ty(self.ty(*src));
                let v = self.get(*src);
                if self.g.has_pointers(self.ty(*src)) {
                    self.barrier(&o, &v, self.ty(*src))?;
                }
                let p = self.tmp();
                self.line(&format!(
                    "{p} = getelementptr %c{}, ptr {o}, i32 0, i32 {}",
                    class.0,
                    field + 1
                ));
                let alias = self.g.field_alias(*class, *field);
                self.line(&format!("store {fty} {v}, ptr {p}{alias}"));
            }
            Inst::CallVirtual {
                dst, slot, args, ..
            } => {
                let ret = self.virtual_ret(*dst, |class| {
                    class.vtable.get(*slot as usize).copied().flatten()
                });
                let o = self.get(args[0]);
                let (k, vp, vt, fp, func) =
                    (self.tmp(), self.tmp(), self.tmp(), self.tmp(), self.tmp());
                self.line(&format!("{k} = load ptr, ptr {o}"));
                self.line(&format!(
                    "{vp} = getelementptr %lynx.class, ptr {k}, i32 0, i32 2"
                ));
                self.line(&format!("{vt} = load ptr, ptr {vp}"));
                self.line(&format!("{fp} = getelementptr ptr, ptr {vt}, i64 {slot}"));
                self.line(&format!("{func} = load ptr, ptr {fp}"));
                self.indirect_call(&func, ret, *dst, args, &o);
            }
            Inst::CallInterface {
                dst,
                interface,
                slot,
                args,
            } => {
                let ret = self.virtual_ret(*dst, |class| {
                    class
                        .itables
                        .iter()
                        .find(|(i, _)| i == interface)
                        .and_then(|(_, slots)| slots.get(*slot as usize).copied().flatten())
                });
                let o = self.get(args[0]);
                let func = self
                    .runtime_call(
                        "lynx_interface_method",
                        &[
                            (C::Ptr, o.clone()),
                            (C::I32, interface.0.to_string()),
                            (C::I32, slot.to_string()),
                        ],
                    )?
                    .expect("a method");
                self.indirect_call(&func, ret, *dst, args, &o);
            }
            Inst::ObjectToString { dst, object } => {
                let o = self.get(*object);
                let r = self.runtime_call("lynx_object_to_string", &[(C::Ptr, o)])?;
                self.set(*dst, &r.expect("a string"));
            }
            Inst::IdentityHash { dst, object } => {
                let o = self.get(*object);
                let r = self.runtime_call("lynx_identity_hash", &[(C::Ptr, o)])?;
                self.set(*dst, &r.expect("a hash"));
            }
            Inst::Hash { dst, src } => {
                let r = self.hash(*src)?;
                self.set(*dst, &r);
            }
            Inst::StringChars { dst, src } => {
                let s = self.get(*src);
                let r = self.runtime_call("lynx_str_chars", &[(C::Str, s)])?;
                self.set(*dst, &r.expect("an array"));
            }
            Inst::CheckedBinary {
                dst,
                overflowed,
                op,
                lhs,
                rhs,
            } => {
                let t = self.ty(*lhs);
                let ty = self.g.ty(t);
                let prefix = if signed(t) { "s" } else { "u" };
                let name = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    _ => "mul",
                };
                let intrinsic = format!("llvm.{prefix}{name}.with.overflow.{ty}");
                self.intrinsic(
                    &intrinsic,
                    &format!("declare {{ {ty}, i1 }} @{intrinsic}({ty}, {ty})"),
                );
                let (a, b) = (self.get(*lhs), self.get(*rhs));
                let (pair, value, flag) = (self.tmp(), self.tmp(), self.tmp());
                self.line(&format!(
                    "{pair} = call {{ {ty}, i1 }} @{intrinsic}({ty} {a}, {ty} {b})"
                ));
                self.line(&format!("{value} = extractvalue {{ {ty}, i1 }} {pair}, 0"));
                self.line(&format!("{flag} = extractvalue {{ {ty}, i1 }} {pair}, 1"));
                self.set(*dst, &value);
                self.set(*overflowed, &flag);
            }
            Inst::InstanceOf { dst, object, test } => {
                let o = self.get(*object);
                let r = match test {
                    TypeTest::Class(c) => self.runtime_call(
                        "lynx_is_class",
                        &[(C::Ptr, o), (C::Ptr, format!("@class{}", c.0))],
                    )?,
                    TypeTest::Interface(i) => self.runtime_call(
                        "lynx_is_interface",
                        &[(C::Ptr, o), (C::I32, i.0.to_string())],
                    )?,
                };
                self.set(*dst, &r.expect("a boolean"));
            }
            Inst::CheckCast { object, test } => {
                let o = self.get(*object);
                match test {
                    TypeTest::Class(c) => {
                        self.runtime_call(
                            "lynx_cast_class",
                            &[(C::Ptr, o), (C::Ptr, format!("@class{}", c.0))],
                        )?;
                    }
                    TypeTest::Interface(i) => {
                        let name = self.g.p.interfaces[i.0 as usize].name.clone();
                        let text = self.g.constant(&Const::Str(name), Type::Str);
                        self.runtime_call(
                            "lynx_cast_interface",
                            &[(C::Ptr, o), (C::I32, i.0.to_string()), (C::Str, text)],
                        )?;
                    }
                }
            }
            Inst::NewArray { dst, len, unset } => {
                let Type::Array(id) = self.ty(*dst) else {
                    unreachable!("validated: array")
                };
                let element = self.g.p.element(id);
                let (size, _) = self.g.layout(element);
                let layout = if self.g.has_pointers(element) {
                    format!("@lay.a{}", id.0)
                } else {
                    "null".to_string()
                };
                let n = self.get(*len);
                let r = self.runtime_call(
                    if *unset {
                        "lynx_new_array_unset"
                    } else {
                        "lynx_new_array_of"
                    },
                    &[(C::I32, n), (C::I64, size.to_string()), (C::Ptr, layout)],
                )?;
                self.set(*dst, &r.expect("an array"));
            }
            Inst::ArrayGet { dst, array, index } => {
                let ety = self.g.ty(self.ty(*dst));
                let p = self.element(*array, *index)?;
                let t = self.tmp();
                let alias = self.g.alias("element");
                self.line(&format!("{t} = load {ety}, ptr {p}{alias}"));
                self.set(*dst, &t);
            }
            Inst::ArraySet { array, index, src } => {
                let ety = self.g.ty(self.ty(*src));
                let p = self.element(*array, *index)?;
                let v = self.get(*src);
                if self.g.has_pointers(self.ty(*src)) {
                    let a = self.get(*array);
                    self.barrier(&a, &v, self.ty(*src))?;
                }
                let alias = self.g.alias("element");
                self.line(&format!("store {ety} {v}, ptr {p}{alias}"));
            }
            Inst::ArrayLength { dst, array } => {
                let a = self.get(*array);
                let t = self.tmp();
                let alias = self.g.alias("length");
                self.line(&format!("{t} = load i32, ptr {a}{alias}"));
                self.set(*dst, &t);
            }
            Inst::ArrayCopy {
                args: [from, start, to, at, count],
            } => {
                let Type::Array(id) = self.ty(*from) else {
                    unreachable!("validated: array")
                };
                let (size, _) = self.g.layout(self.g.p.element(id));
                let args = [
                    (C::Ptr, self.get(*from)),
                    (C::I32, self.get(*start)),
                    (C::Ptr, self.get(*to)),
                    (C::I32, self.get(*at)),
                    (C::I32, self.get(*count)),
                    (C::I64, size.to_string()),
                ];
                self.runtime_call("lynx_array_copy", &args)?;
            }
            Inst::Null { dst } => match self.ty(*dst) {
                Type::Option(id) => {
                    let p = self.tmp();
                    self.line(&format!(
                        "{p} = getelementptr %o{}, ptr %l{}, i32 0, i32 0",
                        id.0, dst.0
                    ));
                    self.line(&format!("store i1 false, ptr {p}"));
                }
                _ => self.set(*dst, "null"),
            },
            Inst::IsNull { dst, src } => {
                let r = self.is_null(*src);
                self.set(*dst, &r);
            }
            Inst::Wrap { dst, src } => {
                let Type::Option(id) = self.ty(*dst) else {
                    unreachable!("validated: option")
                };
                let vty = self.g.ty(self.ty(*src));
                let v = self.get(*src);
                let (has, value) = (self.tmp(), self.tmp());
                self.line(&format!(
                    "{has} = getelementptr %o{}, ptr %l{}, i32 0, i32 0",
                    id.0, dst.0
                ));
                self.line(&format!("store i1 true, ptr {has}"));
                self.line(&format!(
                    "{value} = getelementptr %o{}, ptr %l{}, i32 0, i32 1",
                    id.0, dst.0
                ));
                self.line(&format!("store {vty} {v}, ptr {value}"));
            }
            Inst::Unwrap { dst, src } => match self.ty(*src) {
                Type::Option(id) => {
                    let vty = self.g.ty(self.ty(*dst));
                    let (p, t) = (self.tmp(), self.tmp());
                    self.line(&format!(
                        "{p} = getelementptr %o{}, ptr %l{}, i32 0, i32 1",
                        id.0, src.0
                    ));
                    self.line(&format!("{t} = load {vty}, ptr {p}"));
                    self.set(*dst, &t);
                }
                _ => {
                    let v = self.get(*src);
                    self.set(*dst, &v);
                }
            },
            Inst::CheckNull { src } => {
                let null = self.is_null(*src);
                self.fail_if(&null, "lynx_null_exception", &[])?;
            }
            Inst::TryEnter { .. } | Inst::TryExit => unreachable!("handled by the caller"),
            Inst::Await { .. } => unreachable!("validated: the async lowering removes `await`"),
            Inst::CatchValue { dst } => {
                let r = self.runtime_call("lynx_caught", &[])?;
                self.set(*dst, &r.expect("an exception"));
            }
            Inst::TypeName { dst, object } => {
                let o = self.get(*object);
                let r = self.runtime_call("lynx_type_name", &[(C::Ptr, o)])?;
                self.set(*dst, &r.expect("a name"));
            }
            Inst::StackTrace { dst } => {
                let r = self.runtime_call("lynx_stack_trace", &[])?;
                self.set(*dst, &r.expect("a trace"));
            }
        }
        Ok(())
    }

    /// The return type of a virtual or interface call: its destination's, or, when the
    /// result is ignored, the type every method in that slot returns (slots of unrelated
    /// classes can differ; then the call says `void`, which is safe for results returned
    /// in registers).
    fn virtual_ret(
        &self,
        dst: Option<LocalId>,
        slot_of: impl Fn(&ClassDef) -> Option<FuncId>,
    ) -> Type {
        if let Some(dst) = dst {
            return self.ty(dst);
        }
        let mut rets = self
            .g
            .p
            .classes
            .iter()
            .filter_map(slot_of)
            .map(|f| self.g.p.functions[f.0 as usize].ret);
        match rets.next() {
            Some(first) if rets.all(|r| r == first) => first,
            _ => Type::Void,
        }
    }

    fn indirect_call(
        &mut self,
        func: &str,
        ret: Type,
        dst: Option<LocalId>,
        args: &[LocalId],
        receiver: &str,
    ) {
        let mut texts = vec![format!("ptr {receiver}")];
        for &arg in &args[1..] {
            let ty = self.g.ty(self.ty(arg));
            let v = self.get(arg);
            texts.push(format!("{ty} {v}"));
        }
        let call = format!("{} {func}({})", self.g.ty(ret), texts.join(", "));
        let result = self.call_or_invoke(&call, (ret != Type::Void).then_some(()));
        if let (Some(dst), Some(result)) = (dst, result) {
            self.set(dst, &result);
        }
    }

    fn is_null(&mut self, src: LocalId) -> String {
        match self.ty(src) {
            Type::Option(id) => {
                let (p, has, r) = (self.tmp(), self.tmp(), self.tmp());
                self.line(&format!(
                    "{p} = getelementptr %o{}, ptr %l{}, i32 0, i32 0",
                    id.0, src.0
                ));
                self.line(&format!("{has} = load i1, ptr {p}"));
                self.line(&format!("{r} = xor i1 {has}, true"));
                r
            }
            _ => {
                let v = self.get(src);
                let r = self.tmp();
                self.line(&format!("{r} = icmp eq ptr {v}, null"));
                r
            }
        }
    }

    /// The address of `array[index]`, after the bounds check.
    fn element(&mut self, array: LocalId, index: LocalId) -> Result<String> {
        let Type::Array(id) = self.ty(array) else {
            unreachable!("validated: array")
        };
        let ety = self.g.ty(self.g.p.element(id));
        let a = self.get(array);
        let i = self.get(index);
        let checked = !self.id.is_some_and(|id| {
            self.g
                .p
                .facts
                .in_bounds
                .contains(&(id, self.at.0, self.at.1))
        });
        if checked {
            let (len, outside) = (self.tmp(), self.tmp());
            let alias = self.g.alias("length");
            self.line(&format!("{len} = load i32, ptr {a}{alias}"));
            // Unsigned, so negative indexes are out of range too.
            self.line(&format!("{outside} = icmp uge i32 {i}, {len}"));
            self.fail_if(
                &outside,
                "lynx_index_out_of_bounds",
                &[(C::I32, i.clone()), (C::I32, len)],
            )?;
        }
        let (data, p) = (self.tmp(), self.tmp());
        self.line(&format!(
            "{data} = getelementptr i8, ptr {a}, i64 {ARRAY_HEADER}"
        ));
        self.line(&format!("{p} = getelementptr {ety}, ptr {data}, i32 {i}"));
        Ok(p)
    }

    fn hash(&mut self, src: LocalId) -> Result<String> {
        let t = self.ty(src);
        let x = self.get(src);
        let bits = match t {
            Type::Str => {
                self.g.hash_str = true;
                let r = self.tmp();
                self.line(&format!("{r} = call i32 @lynx.hash.str(%lynx.str {x})"));
                return Ok(r);
            }
            Type::Bool => {
                let r = self.tmp();
                self.line(&format!("{r} = zext i1 {x} to i32"));
                return Ok(r);
            }
            Type::Char => return Ok(x),
            Type::F32 | Type::F64 => {
                let d = if t == Type::F32 {
                    let d = self.tmp();
                    self.line(&format!("{d} = fpext float {x} to double"));
                    d
                } else {
                    x
                };
                let (zero, nan, raw, b1, b2) =
                    (self.tmp(), self.tmp(), self.tmp(), self.tmp(), self.tmp());
                self.line(&format!("{zero} = fcmp oeq double {d}, 0.0"));
                self.line(&format!("{nan} = fcmp uno double {d}, {d}"));
                self.line(&format!("{raw} = bitcast double {d} to i64"));
                self.line(&format!(
                    "{b1} = select i1 {nan}, i64 9221120237041090560, i64 {raw}"
                ));
                self.line(&format!("{b2} = select i1 {zero}, i64 0, i64 {b1}"));
                b2
            }
            t => self.int_cast(&x, t, if signed(t) { Type::I64 } else { Type::U64 }),
        };
        let (shifted, mixed, r) = (self.tmp(), self.tmp(), self.tmp());
        self.line(&format!("{shifted} = lshr i64 {bits}, 32"));
        self.line(&format!("{mixed} = xor i64 {bits}, {shifted}"));
        self.line(&format!("{r} = trunc i64 {mixed} to i32"));
        Ok(r)
    }

    /// An overflow-checked operation through an LLVM intrinsic.
    fn overflow_op(&mut self, name: &str, t: Type, a: &str, b: &str) -> Result<String> {
        let ty = self.g.ty(t);
        let intrinsic = format!("llvm.{name}.with.overflow.{ty}");
        self.intrinsic(
            &intrinsic,
            &format!("declare {{ {ty}, i1 }} @{intrinsic}({ty}, {ty})"),
        );
        let (pair, value, flag) = (self.tmp(), self.tmp(), self.tmp());
        self.line(&format!(
            "{pair} = call {{ {ty}, i1 }} @{intrinsic}({ty} {a}, {ty} {b})"
        ));
        self.line(&format!("{value} = extractvalue {{ {ty}, i1 }} {pair}, 0"));
        self.line(&format!("{flag} = extractvalue {{ {ty}, i1 }} {pair}, 1"));
        self.fail_if(&flag, "lynx_overflow", &[])?;
        Ok(value)
    }

    fn binary(
        &mut self,
        dst: LocalId,
        op: BinOp,
        lhs: LocalId,
        rhs: LocalId,
        overflow: Overflow,
    ) -> Result<()> {
        let t = self.ty(lhs);
        let ty = self.g.ty(t);
        let (a, b) = (self.get(lhs), self.get(rhs));
        if t == Type::Str {
            let eq = self
                .runtime_call("lynx_str_eq", &[(C::Str, a), (C::Str, b)])?
                .expect("a boolean");
            let r = if op == BinOp::Ne {
                let r = self.tmp();
                self.line(&format!("{r} = xor i1 {eq}, true"));
                r
            } else {
                eq
            };
            self.set(dst, &r);
            return Ok(());
        }
        if op.is_comparison() {
            let r = self.tmp();
            if t.is_float() {
                let pred = match op {
                    BinOp::Eq => "oeq",
                    BinOp::Ne => "une",
                    BinOp::Lt => "olt",
                    BinOp::Le => "ole",
                    BinOp::Gt => "ogt",
                    _ => "oge",
                };
                self.line(&format!("{r} = fcmp {pred} {ty} {a}, {b}"));
            } else {
                let s = if signed(t) { "s" } else { "u" };
                let pred = match op {
                    BinOp::Eq => "eq".to_string(),
                    BinOp::Ne => "ne".to_string(),
                    BinOp::Lt => format!("{s}lt"),
                    BinOp::Le => format!("{s}le"),
                    BinOp::Gt => format!("{s}gt"),
                    _ => format!("{s}ge"),
                };
                self.line(&format!("{r} = icmp {pred} {ty} {a}, {b}"));
            }
            self.set(dst, &r);
            return Ok(());
        }
        if t.is_float() {
            let inst = match op {
                BinOp::Add => "fadd",
                BinOp::Sub => "fsub",
                BinOp::Mul => "fmul",
                BinOp::Div => "fdiv",
                _ => "frem",
            };
            let r = self.tmp();
            self.line(&format!("{r} = {inst} {ty} {a}, {b}"));
            self.set(dst, &r);
            return Ok(());
        }
        let s = signed(t);
        let simple = |inst: &str| Some(inst.to_string());
        let plain = match op {
            BinOp::BitAnd => simple("and"),
            BinOp::BitOr => simple("or"),
            BinOp::BitXor => simple("xor"),
            BinOp::Add | BinOp::Sub | BinOp::Mul if overflow == Overflow::Wrap => {
                simple(match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    _ => "mul",
                })
            }
            _ => None,
        };
        if let Some(inst) = plain {
            let r = self.tmp();
            self.line(&format!("{r} = {inst} {ty} {a}, {b}"));
            self.set(dst, &r);
            return Ok(());
        }
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                let name = format!(
                    "{}{}",
                    if s { "s" } else { "u" },
                    match op {
                        BinOp::Add => "add",
                        BinOp::Sub => "sub",
                        _ => "mul",
                    }
                );
                let r = self.overflow_op(&name, t, &a, &b)?;
                self.set(dst, &r);
            }
            BinOp::Shl | BinOp::Shr => {
                // The count, of any integer type, is masked to the operand's width.
                let count_ty = self.ty(rhs);
                let wide = self.int_cast(
                    &b,
                    count_ty,
                    if signed(count_ty) {
                        Type::I64
                    } else {
                        Type::U64
                    },
                );
                let masked = self.tmp();
                self.line(&format!("{masked} = and i64 {wide}, {}", width(t) - 1));
                let count = self.int_cast(&masked, Type::U64, t);
                let inst = match (op, s) {
                    (BinOp::Shl, _) => "shl",
                    (_, true) => "ashr",
                    _ => "lshr",
                };
                let r = self.tmp();
                self.line(&format!("{r} = {inst} {ty} {a}, {count}"));
                self.set(dst, &r);
            }
            BinOp::Div | BinOp::Rem => {
                let zero = self.tmp();
                self.line(&format!("{zero} = icmp eq {ty} {b}, 0"));
                self.fail_if(&zero, "lynx_division_by_zero", &[])?;
                let end = self.label();
                if s {
                    // MIN / -1 overflows; x % -1 is 0. Both are undefined in LLVM.
                    let (minus_one, special) = (self.tmp(), self.label());
                    let normal = self.label();
                    self.line(&format!("{minus_one} = icmp eq {ty} {b}, -1"));
                    self.line(&format!(
                        "br i1 {minus_one}, label %{special}, label %{normal}"
                    ));
                    self.start(&special);
                    if op == BinOp::Rem {
                        self.set(dst, "0");
                    } else {
                        let min = format!("{}", i64::MIN >> (64 - width(t)));
                        let is_min = self.tmp();
                        self.line(&format!("{is_min} = icmp eq {ty} {a}, {min}"));
                        if overflow == Overflow::Trap {
                            self.fail_if(&is_min, "lynx_overflow", &[])?;
                        }
                        // Wrapping: MIN / -1 is MIN, which `sub 0, a` gives as well.
                        let neg = self.tmp();
                        self.line(&format!("{neg} = sub {ty} 0, {a}"));
                        self.set(dst, &neg);
                    }
                    self.line(&format!("br label %{end}"));
                    self.start(&normal);
                }
                let inst = match (op, s) {
                    (BinOp::Div, true) => "sdiv",
                    (BinOp::Div, false) => "udiv",
                    (_, true) => "srem",
                    _ => "urem",
                };
                let r = self.tmp();
                self.line(&format!("{r} = {inst} {ty} {a}, {b}"));
                self.set(dst, &r);
                self.line(&format!("br label %{end}"));
                self.start(&end);
            }
            _ => unreachable!("handled above: {op:?}"),
        }
        Ok(())
    }

    fn convert(&mut self, dst: LocalId, src: LocalId) -> Result<()> {
        let (from, to) = (self.ty(src), self.ty(dst));
        let x = self.get(src);
        let (tf, tt) = (self.g.ty(from), self.g.ty(to));
        let integral = |t: Type| t.is_int() || t == Type::Char || matches!(t, Type::Enum(_));
        let r = match (from, to) {
            (f, t) if integral(f) && t.is_int() => self.int_cast(&x, f, t),
            (f, Type::Char) if f.is_int() => {
                let wide = self.int_cast(&x, f, if signed(f) { Type::I64 } else { Type::U64 });
                self.runtime_call("lynx_char_from_i64", &[(C::I64, wide)])?
                    .expect("a character")
            }
            (Type::Char, Type::Char) => x,
            (f, t) if f.is_int() && t.is_float() => {
                let r = self.tmp();
                let inst = if signed(f) { "sitofp" } else { "uitofp" };
                self.line(&format!("{r} = {inst} {tf} {x} to {tt}"));
                r
            }
            (f, t) if f.is_float() && t.is_int() => {
                // C converts through double; the saturating conversions match the runtime.
                let d = if f == Type::F32 {
                    let d = self.tmp();
                    self.line(&format!("{d} = fpext float {x} to double"));
                    d
                } else {
                    x
                };
                let name = if signed(t) { "fptosi" } else { "fptoui" };
                let intrinsic = format!("llvm.{name}.sat.{tt}.f64");
                self.intrinsic(&intrinsic, &format!("declare {tt} @{intrinsic}(double)"));
                let r = self.tmp();
                self.line(&format!("{r} = call {tt} @{intrinsic}(double {d})"));
                r
            }
            (Type::F64, Type::F32) => {
                let r = self.tmp();
                self.line(&format!("{r} = fptrunc double {x} to float"));
                r
            }
            (Type::F32, Type::F64) => {
                let r = self.tmp();
                self.line(&format!("{r} = fpext float {x} to double"));
                r
            }
            (f, t) if f == t => x,
            (f, t) => unreachable!("validated: convert {} to {}", f.name(), t.name()),
        };
        self.set(dst, &r);
        Ok(())
    }
}

fn extension(c: C) -> &'static str {
    match c {
        C::Bool | C::U8 | C::U16 => " zeroext",
        C::I8 | C::I16 => " signext",
        _ => "",
    }
}

fn handler_name(handler: BlockId) -> String {
    if handler.0 == u32::MAX {
        "top".to_string()
    } else {
        format!("h{}", handler.0)
    }
}

/// For each block reachable from the entry, the `try` handlers active when it starts,
/// innermost last (`None` for unreachable blocks). A handler starts with the regions that
/// were active outside its own.
fn regions(f: &Function) -> Vec<Option<Vec<BlockId>>> {
    let mut at: Vec<Option<Vec<BlockId>>> = vec![None; f.blocks.len()];
    if f.blocks.is_empty() {
        return at;
    }
    at[0] = Some(Vec::new());
    let mut work = vec![0usize];
    while let Some(block) = work.pop() {
        let mut stack = at[block].clone().expect("visited");
        let mut next = Vec::new();
        for inst in &f.blocks[block].insts {
            match inst {
                Inst::TryEnter { handler } => {
                    next.push((handler.0 as usize, stack.clone()));
                    stack.push(*handler);
                }
                Inst::TryExit => {
                    stack.pop();
                }
                _ => {}
            }
        }
        match &f.blocks[block].terminator {
            Terminator::Goto(target) => next.push((target.0 as usize, stack.clone())),
            Terminator::Branch {
                then, otherwise, ..
            } => {
                next.push((then.0 as usize, stack.clone()));
                next.push((otherwise.0 as usize, stack.clone()));
            }
            _ => {}
        }
        for (target, stack) in next {
            if at[target].is_none() {
                at[target] = Some(stack);
                work.push(target);
            }
        }
    }
    at
}

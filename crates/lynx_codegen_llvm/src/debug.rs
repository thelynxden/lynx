//! Debug information (docs/TASKS.md T18.6): a line table and one subprogram per Lynx
//! function, so debuggers can set breakpoints on source lines and show where a program
//! stopped. Windows gets CodeView (for PDB files and Visual Studio), other systems DWARF.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use lynx_diagnostics::Span;
use lynx_ir::ir::{FuncId, Function, Program, Type};

use crate::abi::{Eh, Target};

/// The program's source files, by `FileId`: name (a path) and text.
pub struct Sources {
    pub files: Vec<(String, String)>,
}

pub struct DebugInfo {
    /// The start of each line, per file.
    lines: Vec<Vec<u32>>,
    names: Vec<String>,
    /// Metadata nodes, numbered from 0.
    nodes: Vec<String>,
    files: HashMap<u32, usize>,
    subprograms: HashMap<u32, usize>,
    locations: HashMap<(usize, u32, u32), usize>,
    unit: usize,
    subroutine: usize,
    types: HashMap<Type, usize>,
}

impl DebugInfo {
    pub fn new(sources: &Sources, _program: &Program) -> DebugInfo {
        let lines = sources
            .files
            .iter()
            .map(|(_, text)| {
                std::iter::once(0)
                    .chain(
                        text.bytes()
                            .enumerate()
                            .filter(|&(_, b)| b == b'\n')
                            .map(|(i, _)| i as u32 + 1),
                    )
                    .collect()
            })
            .collect();
        let mut info = DebugInfo {
            lines,
            names: sources.files.iter().map(|(name, _)| name.clone()).collect(),
            nodes: Vec::new(),
            files: HashMap::new(),
            subprograms: HashMap::new(),
            locations: HashMap::new(),
            unit: 0,
            subroutine: 0,
            types: HashMap::new(),
        };
        // The unit's file is the entry module's (the last file loaded is not it, but any
        // file serves: each subprogram names its own).
        let main_file = info.file(info.names.len().saturating_sub(1) as u32);
        info.unit = info.node(format!(
            "distinct !DICompileUnit(language: DW_LANG_C11, file: !{main_file}, producer: \"lynxc {}\", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)",
            env!("CARGO_PKG_VERSION")
        ));
        let types = info.node("!{null}".to_string());
        info.subroutine = info.node(format!("!DISubroutineType(types: !{types})"));
        info
    }

    fn node(&mut self, text: String) -> usize {
        self.nodes.push(text);
        self.nodes.len() - 1
    }

    fn file(&mut self, id: u32) -> usize {
        if let Some(&node) = self.files.get(&id) {
            return node;
        }
        let name = self
            .names
            .get(id as usize)
            .cloned()
            .unwrap_or_else(|| "<unknown>".to_string());
        let path = Path::new(&name);
        let file = path
            .file_name()
            .map_or(name.clone(), |f| f.to_string_lossy().into_owned());
        let dir = path
            .parent()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        let node = self.node(format!(
            "!DIFile(filename: \"{}\", directory: \"{}\")",
            escape(&file),
            escape(&dir)
        ));
        self.files.insert(id, node);
        node
    }

    /// Line and column (both from 1) of a span's start.
    fn line_col(&self, span: Span) -> (u32, u32) {
        let starts = &self.lines[span.file.index()];
        let line = starts.partition_point(|&s| s <= span.start);
        let col = span.start - starts[line - 1] + 1;
        (line as u32, col)
    }

    fn subprogram(&mut self, id: FuncId, f: &Function) -> Option<usize> {
        if let Some(&node) = self.subprograms.get(&id.0) {
            return Some(node);
        }
        let span = f.span?;
        let file = self.file(span.file.index() as u32);
        let (line, _) = self.line_col(span);
        let node = self.node(format!(
            "distinct !DISubprogram(name: \"{}\", linkageName: \"{}\", scope: !{file}, file: !{file}, line: {line}, type: !{}, scopeLine: {line}, spFlags: DISPFlagDefinition, unit: !{})",
            escape(&f.name),
            escape(&f.symbol),
            self.subroutine,
            self.unit
        ));
        self.subprograms.insert(id.0, node);
        Some(node)
    }

    fn at(&mut self, scope: usize, span: Span) -> String {
        let (line, col) = self.line_col(span);
        let node = match self.locations.get(&(scope, line, col)) {
            Some(&node) => node,
            None => {
                let node = self.node(format!(
                    "!DILocation(line: {line}, column: {col}, scope: !{scope})"
                ));
                self.locations.insert((scope, line, col), node);
                node
            }
        };
        format!(", !dbg !{node}")
    }

    /// The attachment for code at the start of a function (or nothing without a span).
    pub fn function_location(&mut self, id: FuncId, f: &Function) -> String {
        match (self.subprogram(id, f), f.span) {
            (Some(scope), Some(span)) => self.at(scope, span),
            _ => String::new(),
        }
    }

    /// The attachment for instruction `index` of a block (`index == insts.len()` for the
    /// terminator): its statement, else the closest earlier one, else the function.
    pub fn location(&mut self, id: FuncId, f: &Function, block: usize, index: usize) -> String {
        let Some(scope) = self.subprogram(id, f) else {
            return String::new();
        };
        let spans = &f.blocks[block].spans;
        let span = spans[..index.min(spans.len())]
            .iter()
            .rev()
            .find_map(|s| *s)
            .or_else(|| spans.get(index).copied().flatten())
            .or(f.span);
        match span {
            Some(span) => self.at(scope, span),
            None => String::new(),
        }
    }

    /// A debugger's description of a type, for the types debuggers can show.
    fn ty(&mut self, ty: Type) -> Option<usize> {
        if let Some(&node) = self.types.get(&ty) {
            return Some(node);
        }
        let basic = |name: &str, size: u32, encoding: &str| {
            format!("!DIBasicType(name: \"{name}\", size: {size}, encoding: {encoding})")
        };
        let text = match ty {
            Type::Bool => basic("boolean", 8, "DW_ATE_boolean"),
            Type::I8 => basic("byte", 8, "DW_ATE_signed"),
            Type::I16 => basic("short", 16, "DW_ATE_signed"),
            Type::I32 => basic("integer", 32, "DW_ATE_signed"),
            Type::I64 => basic("long", 64, "DW_ATE_signed"),
            Type::U8 => basic("ubyte", 8, "DW_ATE_unsigned"),
            Type::U16 => basic("ushort", 16, "DW_ATE_unsigned"),
            Type::U32 => basic("uinteger", 32, "DW_ATE_unsigned"),
            Type::U64 => basic("ulong", 64, "DW_ATE_unsigned"),
            Type::F32 => basic("float", 32, "DW_ATE_float"),
            Type::F64 => basic("double", 64, "DW_ATE_float"),
            Type::Char => basic("character", 32, "DW_ATE_UTF"),
            Type::Enum(_) => basic("enum", 32, "DW_ATE_signed"),
            Type::Object | Type::Array(_) => {
                "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: null, size: 64)".to_string()
            }
            Type::Str => {
                // { const char *data; int64_t len; }
                let byte = self.node(basic("char", 8, "DW_ATE_unsigned_char"));
                let pointer = self.node(format!(
                    "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: !{byte}, size: 64)"
                ));
                let long = self.ty(Type::I64)?;
                let data = self.node(format!(
                    "!DIDerivedType(tag: DW_TAG_member, name: \"data\", baseType: !{pointer}, size: 64)"
                ));
                let length = self.node(format!(
                    "!DIDerivedType(tag: DW_TAG_member, name: \"length\", baseType: !{long}, size: 64, offset: 64)"
                ));
                let members = self.node(format!("!{{!{data}, !{length}}}"));
                format!(
                    "!DICompositeType(tag: DW_TAG_structure_type, name: \"string\", size: 128, elements: !{members})"
                )
            }
            _ => return None,
        };
        let node = self.node(text);
        self.types.insert(ty, node);
        Some(node)
    }

    /// `#dbg_declare` records for the function's named locals (in their stack slots),
    /// for the types debuggers can show.
    pub fn variables(&mut self, id: FuncId, f: &Function) -> String {
        let (Some(scope), Some(span)) = (self.subprogram(id, f), f.span) else {
            return String::new();
        };
        let file = self.file(span.file.index() as u32);
        let (line, _) = self.line_col(span);
        let location = self.at(scope, span);
        let location = location.trim_start_matches(", !dbg ");
        let mut out = String::new();
        for (index, local) in f.locals.iter().enumerate() {
            let Some(name) = &local.name else { continue };
            let Some(ty) = self.ty(local.ty) else {
                continue;
            };
            let arg = f
                .params
                .iter()
                .position(|p| p.0 as usize == index)
                .map(|i| format!(", arg: {}", i + 1))
                .unwrap_or_default();
            let variable = self.node(format!(
                "!DILocalVariable(name: \"{}\"{arg}, scope: !{scope}, file: !{file}, line: {line}, type: !{ty})",
                escape(name)
            ));
            writeln!(
                out,
                "    #dbg_declare(ptr %l{index}, !{variable}, !DIExpression(), {location})"
            )
            .unwrap();
        }
        out
    }

    /// The `!dbg` attachment of a function definition.
    pub fn subprogram_ref(&self, id: FuncId) -> String {
        self.subprograms
            .get(&id.0)
            .map(|node| format!(" !dbg !{node}"))
            .unwrap_or_default()
    }

    /// The metadata nodes, numbered as the attachments refer to them, and the module flags.
    pub fn finish(self, target: &Target) -> String {
        let mut out = String::from("\n");
        let n = self.nodes.len();
        for (index, text) in self.nodes.iter().enumerate() {
            writeln!(out, "!{index} = {text}").unwrap();
        }
        let format = match target.eh {
            Eh::Seh => "!{i32 2, !\"CodeView\", i32 1}",
            Eh::Itanium => "!{i32 7, !\"Dwarf Version\", i32 5}",
        };
        writeln!(out, "!{n} = {format}").unwrap();
        writeln!(
            out,
            "!{} = !{{i32 2, !\"Debug Info Version\", i32 3}}",
            n + 1
        )
        .unwrap();
        writeln!(out, "!llvm.dbg.cu = !{{!{}}}", self.unit).unwrap();
        writeln!(out, "!llvm.module.flags = !{{!{n}, !{}}}", n + 1).unwrap();
        out
    }
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            write!(out, "\\{b:02X}").unwrap();
        }
    }
    out
}

//! The parser must never panic or hang, and printing a clean parse must round-trip.
#![no_main]

use libfuzzer_sys::fuzz_target;
use lynx_diagnostics::SourceMap;
use lynx_syntax::{PrintMode, parse, print_module};

fuzz_target!(|data: &[u8]| {
    let mut sources = SourceMap::new();
    let Ok(file) = lynx_syntax::add_source(&mut sources, "fuzz.lynx", data.to_vec()) else {
        return;
    };
    let parsed = parse(file, sources.file(file).text());
    let printed = print_module(&parsed.module, PrintMode::Source);
    if parsed.has_errors() {
        return;
    }
    let mut again = SourceMap::new();
    let second_file = again.add("printed.lynx", printed.clone());
    let second = parse(second_file, again.file(second_file).text());
    assert!(!second.has_errors(), "printed source does not parse:\n{printed}");
    assert_eq!(
        print_module(&parsed.module, PrintMode::Parenthesized),
        print_module(&second.module, PrintMode::Parenthesized)
    );
});

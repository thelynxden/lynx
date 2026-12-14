//! The interpreter's versions of the runtime functions that standard-library modules
//! declare `native` (Architecture §2.3). Each matches the C runtime's function of the same
//! name (runtime/src/lynx_runtime.c, "Platform layer"), so both backends behave alike.
//!
//! Errors follow the runtime's convention: a function returns a placeholder value and sets
//! a status that `lynx_status()` reads, which the Lynx wrapper turns into an exception.

use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::rc::Rc;

use crate::interp::Value;

/// When the program started, for `lynx_time_ms`.
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Status codes, shared with the C runtime and the Lynx wrappers.
pub mod status {
    pub const OK: i32 = 0;
    pub const NOT_FOUND: i32 = 1;
    pub const PERMISSION: i32 = 2;
    pub const EXISTS: i32 = 3;
    pub const OTHER: i32 = 5;
    pub const END_OF_FILE: i32 = 6;
    pub const INVALID_FORMAT: i32 = 7;
}

/// The runtime functions the interpreter provides.
const SUPPORTED: &[&str] = &[
    "lynx_thread_loop",
    "lynx_thread_set_loop",
    "lynx_thread_start",
    "lynx_thread_join",
    "lynx_mutex_new",
    "lynx_mutex_lock",
    "lynx_mutex_unlock",
    "lynx_mutex_try_lock",
    "lynx_atomic_new",
    "lynx_atomic_get",
    "lynx_atomic_set",
    "lynx_atomic_add",
    "lynx_atomic_compare_set",
    "lynx_time_ms",
    "lynx_sleep_ms",
    "lynx_status",
    "lynx_status_message",
    "lynx_str_join",
    "lynx_parse_long",
    "lynx_parse_double",
    "lynx_format_fixed",
    "lynx_math_sqrt",
    "lynx_math_sin",
    "lynx_math_cos",
    "lynx_math_tan",
    "lynx_math_asin",
    "lynx_math_acos",
    "lynx_math_atan",
    "lynx_math_atan2",
    "lynx_math_exp",
    "lynx_math_log",
    "lynx_math_log10",
    "lynx_math_pow",
    "lynx_math_floor",
    "lynx_math_ceil",
    "lynx_math_round",
    "lynx_fs_read",
    "lynx_fs_write",
    "lynx_fs_exists",
    "lynx_fs_is_directory",
    "lynx_fs_size",
    "lynx_fs_create_directory",
    "lynx_fs_delete",
    "lynx_fs_list",
    "lynx_fs_temp_directory",
    "lynx_fs_open",
    "lynx_fs_read_line",
    "lynx_fs_read_rest",
    "lynx_fs_write_handle",
    "lynx_fs_close",
];

/// Whether the interpreter can run the `native` function with this symbol.
pub fn supported(symbol: &str) -> bool {
    SUPPORTED.contains(&symbol)
}

enum Handle {
    Read(BufReader<fs::File>),
    Write(fs::File),
}

#[derive(Default)]
pub(crate) struct Natives {
    status: i32,
    message: String,
    /// Open files; a handle is its index plus one.
    files: Vec<Option<Handle>>,
    temp_count: u32,
    /// lynx:core's event loop: the interpreter's one thread has one.
    event_loop: Option<Value>,
}

fn text(value: &Value) -> Rc<str> {
    match value {
        Value::Str(s) => Rc::clone(s),
        other => unreachable!("validated: a string argument, found {other:?}"),
    }
}

fn int(value: &Value) -> i128 {
    match value {
        Value::Int(v) => *v,
        other => unreachable!("validated: an integer argument, found {other:?}"),
    }
}

fn float(value: &Value) -> f64 {
    match value {
        Value::Float(v) => *v,
        other => unreachable!("validated: a double argument, found {other:?}"),
    }
}

fn string(s: &str) -> Value {
    Value::Str(Rc::from(s))
}

/// `[+-]digits`, as both backends accept it.
fn parse_long(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// A decimal number: `[+-](digits[.digits] | .digits)[(e|E)[+-]digits]`. Too large gives
/// an infinity, as in C.
pub(crate) fn valid_double(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let fraction = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits += i - fraction;
    }
    if digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exponent = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exponent {
            return false;
        }
    }
    i == b.len()
}

fn fixed(value: f64, decimals: i128) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    format!("{:.*}", decimals.clamp(0, 20) as usize, value)
}

impl Natives {
    fn fail(&mut self, error: &std::io::Error) {
        use std::io::ErrorKind as K;
        self.status = match error.kind() {
            K::NotFound => status::NOT_FOUND,
            K::PermissionDenied => status::PERMISSION,
            K::AlreadyExists => status::EXISTS,
            _ => status::OTHER,
        };
        self.message = error.to_string();
    }

    fn ok(&mut self) {
        self.status = status::OK;
        self.message.clear();
    }

    /// Runs the runtime function `symbol`.
    pub(crate) fn call(&mut self, symbol: &str, args: &[Value]) -> Value {
        let unary = |f: fn(f64) -> f64| Value::Float(f(float(&args[0])));
        match symbol {
            "lynx_status" => Value::Int(i128::from(self.status)),
            "lynx_status_message" => string(&self.message),
            "lynx_str_join" => {
                let Value::Array(parts) = &args[0] else {
                    unreachable!("validated: a string array")
                };
                let parts: Vec<Rc<str>> = parts.borrow().iter().map(text).collect();
                let parts: Vec<&str> = parts.iter().map(|p| &**p).collect();
                string(&parts.join(&*text(&args[1])))
            }
            "lynx_parse_long" => match parse_long(&text(&args[0])) {
                Some(value) => {
                    self.ok();
                    Value::Int(i128::from(value))
                }
                None => {
                    self.status = status::INVALID_FORMAT;
                    Value::Int(0)
                }
            },
            "lynx_parse_double" => {
                let s = text(&args[0]);
                if valid_double(&s) {
                    self.ok();
                    Value::Float(s.parse().unwrap_or(0.0))
                } else {
                    self.status = status::INVALID_FORMAT;
                    Value::Float(0.0)
                }
            }
            "lynx_format_fixed" => string(&fixed(float(&args[0]), int(&args[1]))),
            "lynx_math_sqrt" => unary(f64::sqrt),
            "lynx_math_sin" => unary(f64::sin),
            "lynx_math_cos" => unary(f64::cos),
            "lynx_math_tan" => unary(f64::tan),
            "lynx_math_asin" => unary(f64::asin),
            "lynx_math_acos" => unary(f64::acos),
            "lynx_math_atan" => unary(f64::atan),
            "lynx_math_exp" => unary(f64::exp),
            "lynx_math_log" => unary(f64::ln),
            "lynx_math_log10" => unary(f64::log10),
            "lynx_math_floor" => unary(f64::floor),
            "lynx_math_ceil" => unary(f64::ceil),
            "lynx_math_round" => unary(f64::round),
            "lynx_math_atan2" => Value::Float(float(&args[0]).atan2(float(&args[1]))),
            "lynx_math_pow" => Value::Float(float(&args[0]).powf(float(&args[1]))),
            "lynx_fs_read" => match fs::read(&*text(&args[0])) {
                Ok(bytes) => {
                    self.ok();
                    string(&String::from_utf8_lossy(&bytes))
                }
                Err(error) => {
                    self.fail(&error);
                    string("")
                }
            },
            "lynx_fs_write" => {
                let append = matches!(args[2], Value::Bool(true));
                let result = fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .append(append)
                    .truncate(!append)
                    .open(&*text(&args[0]))
                    .and_then(|mut file| file.write_all(text(&args[1]).as_bytes()));
                match result {
                    Ok(()) => self.ok(),
                    Err(error) => self.fail(&error),
                }
                Value::Void
            }
            "lynx_fs_exists" => {
                self.ok();
                Value::Bool(fs::metadata(&*text(&args[0])).is_ok())
            }
            "lynx_fs_is_directory" => {
                self.ok();
                Value::Bool(fs::metadata(&*text(&args[0])).is_ok_and(|m| m.is_dir()))
            }
            "lynx_fs_size" => match fs::metadata(&*text(&args[0])) {
                Ok(metadata) => {
                    self.ok();
                    Value::Int(i128::from(metadata.len()))
                }
                Err(error) => {
                    self.fail(&error);
                    Value::Int(0)
                }
            },
            "lynx_fs_create_directory" => {
                match fs::create_dir(&*text(&args[0])) {
                    Ok(()) => self.ok(),
                    Err(error) => self.fail(&error),
                }
                Value::Void
            }
            "lynx_fs_delete" => {
                let path = text(&args[0]);
                let result = match fs::metadata(&*path) {
                    Ok(metadata) if metadata.is_dir() => fs::remove_dir(&*path),
                    Ok(_) => fs::remove_file(&*path),
                    Err(error) => Err(error),
                };
                match result {
                    Ok(()) => self.ok(),
                    Err(error) => self.fail(&error),
                }
                Value::Void
            }
            "lynx_fs_list" => {
                let entries = fs::read_dir(&*text(&args[0])).and_then(|entries| {
                    entries
                        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
                        .collect::<Result<Vec<String>, _>>()
                });
                let mut names = match entries {
                    Ok(names) => {
                        self.ok();
                        names
                    }
                    Err(error) => {
                        self.fail(&error);
                        Vec::new()
                    }
                };
                names.sort();
                let values = names.iter().map(|n| string(n)).collect();
                Value::Array(Rc::new(RefCell::new(values)))
            }
            "lynx_fs_temp_directory" => {
                let base = std::env::temp_dir();
                loop {
                    self.temp_count += 1;
                    let nanos = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.subsec_nanos());
                    let dir = base.join(format!(
                        "lynx-{}-{}-{nanos}",
                        std::process::id(),
                        self.temp_count
                    ));
                    match fs::create_dir(&dir) {
                        Ok(()) => {
                            self.ok();
                            return string(&dir.to_string_lossy());
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(error) => {
                            self.fail(&error);
                            return string("");
                        }
                    }
                }
            }
            "lynx_fs_open" => {
                let path = text(&args[0]);
                let handle = match int(&args[1]) {
                    0 => fs::File::open(&*path).map(|f| Handle::Read(BufReader::new(f))),
                    mode => fs::OpenOptions::new()
                        .write(true)
                        .create(true)
                        .append(mode == 2)
                        .truncate(mode != 2)
                        .open(&*path)
                        .map(Handle::Write),
                };
                match handle {
                    Ok(handle) => {
                        self.ok();
                        self.files.push(Some(handle));
                        Value::Int(self.files.len() as i128)
                    }
                    Err(error) => {
                        self.fail(&error);
                        Value::Int(0)
                    }
                }
            }
            "lynx_fs_read_line" => {
                let Some(Some(Handle::Read(reader))) =
                    self.files.get_mut(int(&args[0]) as usize - 1)
                else {
                    self.status = status::OTHER;
                    self.message = "the file is not open for reading".to_string();
                    return string("");
                };
                let mut line = Vec::new();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) => {
                        self.status = status::END_OF_FILE;
                        string("")
                    }
                    Ok(_) => {
                        if line.last() == Some(&b'\n') {
                            line.pop();
                            if line.last() == Some(&b'\r') {
                                line.pop();
                            }
                        }
                        self.ok();
                        string(&String::from_utf8_lossy(&line))
                    }
                    Err(error) => {
                        self.fail(&error);
                        string("")
                    }
                }
            }
            "lynx_fs_read_rest" => {
                let Some(Some(Handle::Read(reader))) =
                    self.files.get_mut(int(&args[0]) as usize - 1)
                else {
                    self.status = status::OTHER;
                    self.message = "the file is not open for reading".to_string();
                    return string("");
                };
                let mut bytes = Vec::new();
                match reader.read_to_end(&mut bytes) {
                    Ok(_) => {
                        self.ok();
                        string(&String::from_utf8_lossy(&bytes))
                    }
                    Err(error) => {
                        self.fail(&error);
                        string("")
                    }
                }
            }
            "lynx_fs_write_handle" => {
                let Some(Some(Handle::Write(file))) =
                    self.files.get_mut(int(&args[0]) as usize - 1)
                else {
                    self.status = status::OTHER;
                    self.message = "the file is not open for writing".to_string();
                    return Value::Void;
                };
                match file.write_all(text(&args[1]).as_bytes()) {
                    Ok(()) => self.ok(),
                    Err(error) => self.fail(&error),
                }
                Value::Void
            }
            "lynx_fs_close" => {
                if let Some(slot) = self.files.get_mut(int(&args[0]) as usize - 1) {
                    *slot = None;
                }
                self.ok();
                Value::Void
            }
            "lynx_thread_loop" => self.event_loop.clone().unwrap_or(Value::Null),
            "lynx_thread_set_loop" => {
                self.event_loop = Some(args[0].clone());
                Value::Void
            }
            // Threads run to the end when they start (crate::interp), so there is nothing to
            // wait for and no other thread to lock out.
            "lynx_thread_join" | "lynx_mutex_lock" | "lynx_mutex_unlock" => Value::Void,
            "lynx_mutex_new" => Value::Null,
            "lynx_mutex_try_lock" => Value::Bool(true),
            // An atomic cell: an array of one `long`.
            "lynx_atomic_new" => Value::Array(Rc::new(RefCell::new(vec![args[0].clone()]))),
            "lynx_atomic_get"
            | "lynx_atomic_set"
            | "lynx_atomic_add"
            | "lynx_atomic_compare_set" => {
                let Value::Array(cell) = &args[0] else {
                    unreachable!("validated: an atomic cell")
                };
                let mut cell = cell.borrow_mut();
                let current = int(&cell[0]);
                match symbol {
                    "lynx_atomic_get" => Value::Int(current),
                    "lynx_atomic_set" => {
                        cell[0] = args[1].clone();
                        Value::Void
                    }
                    "lynx_atomic_add" => {
                        let next = (current as i64).wrapping_add(int(&args[1]) as i64);
                        cell[0] = Value::Int(i128::from(next));
                        Value::Int(i128::from(next))
                    }
                    _ => {
                        let swap = current == int(&args[1]);
                        if swap {
                            cell[0] = args[2].clone();
                        }
                        Value::Bool(swap)
                    }
                }
            }
            // Milliseconds on a clock that never goes back (the event loop's timers).
            "lynx_time_ms" => {
                let started = *START.get_or_init(std::time::Instant::now);
                Value::Int(started.elapsed().as_millis() as i128)
            }
            "lynx_sleep_ms" => {
                let ms = int(&args[0]).max(0) as u64;
                std::thread::sleep(std::time::Duration::from_millis(ms));
                Value::Void
            }
            other => unreachable!("lynxc checks that the interpreter has `{other}`"),
        }
    }
}

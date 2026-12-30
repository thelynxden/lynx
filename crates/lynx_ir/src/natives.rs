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
    "lynx_net_listen",
    "lynx_net_port",
    "lynx_net_accept",
    "lynx_net_connect",
    "lynx_net_receive",
    "lynx_net_send",
    "lynx_net_poll",
    "lynx_net_data",
    "lynx_net_finish",
    "lynx_net_close",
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
    "lynx_bytes_from_text",
    "lynx_bytes_to_text",
    "lynx_float_bits",
    "lynx_float_from_bits",
    "lynx_double_bits",
    "lynx_double_from_bits",
    "lynx_fs_read_bytes",
    "lynx_fs_write_bytes",
    "lynx_net_send_bytes",
    "lynx_net_data_bytes",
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
    "lynx_env_get",
    "lynx_fs_read",
    "lynx_fs_write",
    "lynx_fs_exists",
    "lynx_fs_is_directory",
    "lynx_fs_size",
    "lynx_fs_create_directory",
    "lynx_fs_delete",
    "lynx_fs_list",
    "lynx_fs_temp_directory",
    "lynx_process_run",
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

/// Whether a sandboxed program (`interp::run_sandboxed`) may call it: only functions whose
/// result depends on nothing but their arguments and the program itself. New runtime
/// functions stay out until they are listed here.
pub(crate) fn sandboxed(symbol: &str) -> bool {
    symbol.starts_with("lynx_math_")
        || symbol.starts_with("lynx_atomic_")
        || symbol.starts_with("lynx_mutex_")
        || matches!(
            symbol,
            "lynx_status"
                | "lynx_status_message"
                | "lynx_str_join"
                | "lynx_bytes_from_text"
                | "lynx_bytes_to_text"
                | "lynx_float_bits"
                | "lynx_float_from_bits"
                | "lynx_double_bits"
                | "lynx_double_from_bits"
                | "lynx_parse_long"
                | "lynx_parse_double"
                | "lynx_format_fixed"
                | "lynx_thread_loop"
                | "lynx_thread_set_loop"
                | "lynx_thread_start"
                | "lynx_thread_join"
        )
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
    net: Net,
}

/// Sockets (lynx:networking), non-blocking: `lynx_net_poll` tries the pending operations
/// until one finishes, like the runtime does when the system reports a socket ready.
#[derive(Default)]
struct Net {
    sockets: std::collections::HashMap<i64, Socket>,
    next_socket: i64,
    ops: std::collections::HashMap<i64, Op>,
    next_op: i64,
    pending: Vec<i64>,
    finished: std::collections::VecDeque<i64>,
}

enum Socket {
    Listener(std::net::TcpListener),
    Stream(std::net::TcpStream),
}

enum OpKind {
    Accept,
    Receive(usize),
    Send(Vec<u8>),
}

struct Op {
    kind: OpKind,
    socket: i64,
    data: Vec<u8>,
    result: i64,
    error: Option<(i32, String)>,
}

impl Net {
    fn add_socket(&mut self, socket: Socket) -> i64 {
        self.next_socket += 1;
        self.sockets.insert(self.next_socket, socket);
        self.next_socket
    }

    fn start(&mut self, kind: OpKind, socket: i64) -> i64 {
        self.next_op += 1;
        let id = self.next_op;
        self.ops.insert(
            id,
            Op {
                kind,
                socket,
                data: Vec::new(),
                result: 0,
                error: None,
            },
        );
        if self.attempt(id) {
            self.finished.push_back(id);
        } else {
            self.pending.push(id);
        }
        id
    }

    fn finish_now(&mut self, error: Option<(i32, String)>, result: i64) -> i64 {
        self.next_op += 1;
        let id = self.next_op;
        self.ops.insert(
            id,
            Op {
                kind: OpKind::Accept,
                socket: 0,
                data: Vec::new(),
                result,
                error,
            },
        );
        self.finished.push_back(id);
        id
    }

    /// Tries an operation; true when it finished.
    fn attempt(&mut self, id: i64) -> bool {
        use std::io::ErrorKind;
        let op = self.ops.get_mut(&id).expect("an operation");
        let Some(socket) = self.sockets.get_mut(&op.socket) else {
            op.error = Some((status::OTHER, "the socket is closed".to_string()));
            return true;
        };
        let outcome: std::io::Result<Option<i64>> = match (&mut op.kind, socket) {
            (OpKind::Accept, Socket::Listener(listener)) => match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(true);
                    let _ = stream.set_nodelay(true);
                    let new = Socket::Stream(stream);
                    self.next_socket += 1;
                    self.sockets.insert(self.next_socket, new);
                    Ok(Some(self.next_socket))
                }
                Err(e) => Err(e),
            },
            (OpKind::Receive(max), Socket::Stream(stream)) => {
                let mut buffer = vec![0u8; (*max).max(1)];
                match stream.read(&mut buffer) {
                    Ok(n) => {
                        buffer.truncate(n);
                        op.data = buffer;
                        Ok(Some(n as i64))
                    }
                    Err(e) => Err(e),
                }
            }
            (OpKind::Send(data), Socket::Stream(stream)) => {
                let mut result = Ok(None);
                while !data.is_empty() {
                    match stream.write(data) {
                        Ok(n) => {
                            data.drain(..n);
                            op.result += n as i64;
                        }
                        Err(e) => {
                            result = Err(e);
                            break;
                        }
                    }
                }
                if data.is_empty() {
                    Ok(Some(op.result))
                } else {
                    result
                }
            }
            _ => Err(std::io::Error::other("wrong kind of socket")),
        };
        let op = self.ops.get_mut(&id).expect("an operation");
        match outcome {
            Ok(Some(result)) => {
                op.result = result;
                true
            }
            Ok(None) => false,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => false,
            Err(e) => {
                op.error = Some((status::OTHER, e.to_string()));
                true
            }
        }
    }

    fn poll(&mut self, timeout: i64) -> i64 {
        let deadline = (timeout >= 0)
            .then(|| std::time::Instant::now() + std::time::Duration::from_millis(timeout as u64));
        loop {
            if let Some(id) = self.finished.pop_front() {
                return id;
            }
            if self.pending.is_empty() {
                return 0;
            }
            for id in std::mem::take(&mut self.pending) {
                if self.attempt(id) {
                    self.finished.push_back(id);
                } else {
                    self.pending.push(id);
                }
            }
            if !self.finished.is_empty() {
                continue;
            }
            if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                return 0;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// `host:port` as the runtime resolves it: the first address found.
fn address(host: &str, port: i128, passive: bool) -> Result<std::net::SocketAddr, String> {
    use std::net::ToSocketAddrs;
    let host = if host.is_empty() && passive {
        "0.0.0.0"
    } else {
        host
    };
    (host, port as u16)
        .to_socket_addrs()
        .ok()
        .and_then(|mut found| found.next())
        .ok_or_else(|| format!("cannot find the address of {host}"))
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

/// The content of a `ubyte[]`.
fn bytes(value: &Value) -> Vec<u8> {
    match value {
        Value::Array(elements) => elements.borrow().iter().map(|b| int(b) as u8).collect(),
        other => unreachable!("validated: a byte array argument, found {other:?}"),
    }
}

fn bytes_value(bytes: &[u8]) -> Value {
    let elements = bytes.iter().map(|&b| Value::Int(i128::from(b))).collect();
    Value::Array(Rc::new(RefCell::new(elements)))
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

    fn fail_with(&mut self, code: i32, message: String) {
        self.status = code;
        self.message = message;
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
            "lynx_bytes_from_text" => bytes_value(text(&args[0]).as_bytes()),
            "lynx_bytes_to_text" => {
                let (start, count) = (int(&args[1]) as usize, int(&args[2]) as usize);
                match std::str::from_utf8(&bytes(&args[0])[start..start + count]) {
                    Ok(valid) => {
                        self.ok();
                        string(valid)
                    }
                    Err(_) => {
                        self.status = status::INVALID_FORMAT;
                        string("")
                    }
                }
            }
            "lynx_float_bits" => Value::Int(i128::from((float(&args[0]) as f32).to_bits() as i32)),
            "lynx_float_from_bits" => Value::Float(f64::from(f32::from_bits(int(&args[0]) as u32))),
            "lynx_double_bits" => Value::Int(i128::from(float(&args[0]).to_bits() as i64)),
            "lynx_double_from_bits" => Value::Float(f64::from_bits(int(&args[0]) as u64)),
            "lynx_fs_read_bytes" => match fs::read(&*text(&args[0])) {
                Ok(content) => {
                    self.ok();
                    bytes_value(&content)
                }
                Err(error) => {
                    self.fail(&error);
                    bytes_value(&[])
                }
            },
            "lynx_fs_write" | "lynx_fs_write_bytes" => {
                let content = match &args[1] {
                    Value::Str(text) => text.as_bytes().to_vec(),
                    array => bytes(array),
                };
                let append = matches!(args[2], Value::Bool(true));
                let result = fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .append(append)
                    .truncate(!append)
                    .open(&*text(&args[0]))
                    .and_then(|mut file| file.write_all(&content));
                match result {
                    Ok(()) => self.ok(),
                    Err(error) => self.fail(&error),
                }
                Value::Void
            }
            "lynx_env_get" => match std::env::var(&*text(&args[0])) {
                Ok(value) => {
                    self.ok();
                    string(&value)
                }
                Err(_) => {
                    self.fail_with(status::NOT_FOUND, String::new());
                    string("")
                }
            },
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
            "lynx_process_run" => {
                let Value::Array(arguments) = &args[1] else {
                    unreachable!("validated: a string array")
                };
                let arguments: Vec<Rc<str>> = arguments.borrow().iter().map(text).collect();
                // Standard input, output, and error are the interpreter's own.
                match std::process::Command::new(&*text(&args[0]))
                    .args(arguments.iter().map(|a| &**a))
                    .status()
                {
                    Ok(status) => {
                        self.ok();
                        Value::Int(i128::from(exit_code(status)))
                    }
                    Err(error) => {
                        self.fail(&error);
                        Value::Int(-1)
                    }
                }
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
            "lynx_net_listen" => match address(&text(&args[0]), int(&args[1]), true) {
                Err(message) => {
                    self.fail_with(status::NOT_FOUND, message);
                    Value::Int(-1)
                }
                Ok(at) => match std::net::TcpListener::bind(at) {
                    Ok(listener) => {
                        let _ = listener.set_nonblocking(true);
                        self.ok();
                        Value::Int(i128::from(self.net.add_socket(Socket::Listener(listener))))
                    }
                    Err(e) => {
                        self.fail_with(status::OTHER, e.to_string());
                        Value::Int(-1)
                    }
                },
            },
            "lynx_net_port" => {
                let port = match self.net.sockets.get(&(int(&args[0]) as i64)) {
                    Some(Socket::Listener(l)) => l.local_addr().map(|a| a.port()).unwrap_or(0),
                    Some(Socket::Stream(s)) => s.local_addr().map(|a| a.port()).unwrap_or(0),
                    None => 0,
                };
                Value::Int(i128::from(port))
            }
            "lynx_net_accept" => {
                self.ok();
                Value::Int(i128::from(
                    self.net.start(OpKind::Accept, int(&args[0]) as i64),
                ))
            }
            "lynx_net_connect" => match address(&text(&args[0]), int(&args[1]), false) {
                Err(message) => {
                    self.fail_with(status::NOT_FOUND, message);
                    Value::Int(-1)
                }
                Ok(at) => {
                    self.ok();
                    let id = match std::net::TcpStream::connect(at) {
                        Ok(stream) => {
                            let _ = stream.set_nonblocking(true);
                            let _ = stream.set_nodelay(true);
                            let socket = self.net.add_socket(Socket::Stream(stream));
                            self.net.finish_now(None, socket)
                        }
                        Err(e) => self
                            .net
                            .finish_now(Some((status::OTHER, e.to_string())), -1),
                    };
                    Value::Int(i128::from(id))
                }
            },
            "lynx_net_receive" => {
                self.ok();
                let max = int(&args[1]).max(1) as usize;
                Value::Int(i128::from(
                    self.net.start(OpKind::Receive(max), int(&args[0]) as i64),
                ))
            }
            "lynx_net_send" | "lynx_net_send_bytes" => {
                self.ok();
                let data = match &args[1] {
                    Value::Str(text) => text.as_bytes().to_vec(),
                    array => bytes(array),
                };
                Value::Int(i128::from(
                    self.net.start(OpKind::Send(data), int(&args[0]) as i64),
                ))
            }
            "lynx_net_poll" => Value::Int(i128::from(self.net.poll(int(&args[0]) as i64))),
            "lynx_net_data_bytes" => {
                let op = self.net.ops.get(&(int(&args[0]) as i64));
                let received = op.filter(|op| op.error.is_none());
                bytes_value(received.map_or(&[], |op| &op.data))
            }
            "lynx_net_data" => {
                let data = self
                    .net
                    .ops
                    .get(&(int(&args[0]) as i64))
                    .filter(|op| op.error.is_none())
                    .map(|op| String::from_utf8_lossy(&op.data).into_owned())
                    .unwrap_or_default();
                string(&data)
            }
            "lynx_net_finish" => {
                let op = self
                    .net
                    .ops
                    .remove(&(int(&args[0]) as i64))
                    .expect("an operation");
                match op.error {
                    None => {
                        self.ok();
                        Value::Int(i128::from(op.result))
                    }
                    Some((code, message)) => {
                        self.fail_with(code, message);
                        Value::Int(-1)
                    }
                }
            }
            "lynx_net_close" => {
                let id = int(&args[0]) as i64;
                self.net.sockets.remove(&id);
                // Operations waiting on the socket finish with an error when tried next.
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

/// A child's exit code, as the C runtime reports it: on Unix, 128 plus the signal that
/// killed it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    -1
}

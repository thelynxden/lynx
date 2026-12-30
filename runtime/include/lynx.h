/*
 * The Lynx runtime interface, included by every generated C file.
 *
 * Arithmetic helpers implement Specification 4.1 without undefined behaviour:
 * - lynx_add_i32 and friends stop with OverflowException when the result does not fit
 *   (Debug builds);
 * - lynx_wadd_i32 and friends wrap to the low bits (Release builds);
 * - integer division by zero always stops with ArithmeticException.
 * Signed wrapping is done in unsigned arithmetic, because signed overflow is undefined in C.
 */
#ifndef LYNX_H
#define LYNX_H

#include <math.h>
#include <setjmp.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(_MSC_VER)
#define LYNX_NORETURN __declspec(noreturn)
#else
#define LYNX_NORETURN _Noreturn
#endif

/* An immutable UTF-8 string. */
typedef struct lynx_str {
    const char *data;
    int64_t len;
} lynx_str;

LYNX_NORETURN void lynx_overflow(void);
LYNX_NORETURN void lynx_division_by_zero(void);
LYNX_NORETURN void lynx_unreachable(void);
/* `!!` on null, and a switch on null without `case null`. */
LYNX_NORETURN void lynx_null_exception(void);

/* Zeroed, garbage-collected memory for objects and boxed values. */
void *lynx_alloc_object(size_t size);

/* Objects (Specification 11): a header, then the fields, the superclass's first. */

/* Any function, as stored in a vtable; calls cast it back to the method's real type. */
typedef void (*lynx_fn)(void);

/* A class's methods for one interface it implements, by the interface's number. */
typedef struct lynx_itable {
    int32_t interface;
    const lynx_fn *methods;
} lynx_itable;

/* Where the pointers are in a value, for the collector of LLVM builds: `count` byte
 * offsets into it, and its `size` (an array element's). Strings count by their text. */
typedef struct lynx_layout {
    int32_t size;
    int32_t count;
    const int32_t *offsets;
} lynx_layout;

/* Runtime type information, one per class. */
typedef struct lynx_class {
    lynx_str name;
    const struct lynx_class *parent;
    const lynx_fn *vtable;
    /* Every interface the class implements, directly or not. */
    const lynx_itable *itables;
    int32_t itable_count;
    size_t size;
    /* The fields that hold pointers, from the object's start; NULL when none do (and in C
     * backend builds, whose collector finds pointers by itself). */
    const lynx_layout *layout;
} lynx_class;

typedef struct lynx_object {
    const lynx_class *klass;
    /* Object.hashCode(), or 0 until it is first asked for (lynx_identity_hash). */
    int32_t hash;
} lynx_object;

#define LYNX_VTABLE(object) (((const lynx_object *)(object))->klass->vtable)

/* A new object of a class, every field zeroed. */
void *lynx_new(const lynx_class *klass);
/* Object.toString(): the class name, "@", and the hash in hexadecimal. */
lynx_str lynx_object_to_string(void *object);
int32_t lynx_identity_hash(void *object);
/* The method in `slot` of the object's table for `interface` (Specification 12). */
lynx_fn lynx_interface_method(void *object, int32_t interface, int32_t slot);
/* `object is T` for a class (or its subclasses) and for an interface. */
bool lynx_is_class(void *object, const lynx_class *klass);
bool lynx_is_interface(void *object, int32_t interface);
/* Arrays (Specification 17.1): a header, then the elements. */

typedef struct lynx_array {
    int32_t length;
    int32_t padding;
    /* The elements' pointers (lynx_new_array_of); NULL for an array the runtime made. */
    const lynx_layout *layout;
} lynx_array;

#define LYNX_ARRAY_DATA(array) ((void *)((lynx_array *)(array) + 1))

/* A new array of zeroed elements, which the collector scans conservatively. */
lynx_array *lynx_new_array(int32_t length, size_t element_size);
/* The same, with the elements' pointers given: NULL when they hold none. */
lynx_array *lynx_new_array_of(int32_t length, size_t element_size, const lynx_layout *layout);
/* The same, for the library's collections: elements without pointers may hold anything. */
lynx_array *lynx_new_array_unset(int32_t length, size_t element_size, const lynx_layout *layout);
/* The write barrier's slow path (LLVM builds): `object` is old and about to have a pointer
 * stored into it. */
void lynx_gc_remember(void *object);
/* The same, when the pointer is known: it does nothing when the collector need not know. */
void lynx_gc_store(void *object, void *value);
/* Memory outside the heap that holds pointers into it: the program's globals. */
void lynx_gc_add_roots(void *start, int64_t size);
LYNX_NORETURN void lynx_index_out_of_bounds(int32_t index, int32_t length);
/* Copies `count` elements from index `start` of `from` to index `at` of `to`, which may be
 * the same array. */
void lynx_array_copy(const lynx_array *from, int32_t start, lynx_array *to, int32_t at,
                     int32_t count, size_t element_size);
/* The command-line arguments after the program name, as a `string[]`. */
lynx_array *lynx_args(int argc, char **argv);

static inline int32_t lynx_index(const lynx_array *array, int32_t index) {
    if (index < 0 || index >= array->length) lynx_index_out_of_bounds(index, array->length);
    return index;
}

/* Exceptions (Specification 20). */

/* A `try` region's handler: where a throw jumps back to. */
typedef struct lynx_handler {
    jmp_buf jump;
    struct lynx_handler *previous;
    int32_t trace_depth;
} lynx_handler;

void lynx_push_handler(lynx_handler *handler);
void lynx_pop_handler(void);
/* Jumps to the innermost handler, which is popped first. */
LYNX_NORETURN void lynx_throw(void *exception);
/* The exception a handler caught. */
void *lynx_caught(void);
/* Defined by the generated code: throws the lynx:core exception for a runtime error. */
LYNX_NORETURN void lynx_raise(int32_t kind, lynx_str message);

/* Stack traces in debug builds: functions record their names as they run. */
void lynx_trace_push(const char *name);
void lynx_trace_pop(void);
int32_t lynx_trace_mark(void);
void lynx_trace_reset(int32_t depth);
lynx_str lynx_stack_trace(void);
lynx_str lynx_type_name(void *object);

/* `object as T`: stops with CastException unless the object is a `T` named `target`. */
void lynx_cast_class(void *object, const lynx_class *klass);
void lynx_cast_interface(void *object, int32_t interface, lynx_str target);
/* The collector's heap size in bytes, for tests that check memory stays bounded. */
int64_t lynx_heap_size(void);

lynx_str lynx_str_lit(const char *data, int64_t len);
lynx_str lynx_str_concat(lynx_str a, lynx_str b);
bool lynx_str_eq(lynx_str a, lynx_str b);
lynx_str lynx_str_from_i64(int64_t value);
lynx_str lynx_str_from_u64(uint64_t value);
lynx_str lynx_str_from_f64(double value);
lynx_str lynx_str_from_f32(float value);
lynx_str lynx_str_from_bool(bool value);
lynx_str lynx_str_from_char(uint32_t value);
/* String methods (Specification 4.3). Lengths and indexes are byte offsets. */
int32_t lynx_str_length(lynx_str s);
bool lynx_str_is_empty(lynx_str s);
lynx_str lynx_str_trim(lynx_str s);
lynx_str lynx_str_to_upper(lynx_str s);
lynx_str lynx_str_to_lower(lynx_str s);
bool lynx_str_contains(lynx_str s, lynx_str needle);
bool lynx_str_starts_with(lynx_str s, lynx_str prefix);
bool lynx_str_ends_with(lynx_str s, lynx_str suffix);
int32_t lynx_str_index_of(lynx_str s, lynx_str needle);
int32_t lynx_str_compare(lynx_str a, lynx_str b);
lynx_str lynx_str_substring(lynx_str s, int32_t start, int32_t end);

void lynx_print(lynx_str text);
void lynx_println(lynx_str text);
void lynx_println_empty(void);
/* A line on standard error. */
void lynx_eprintln(lynx_str text);

/* An integer as a character; invalid code points become U+FFFD. */
uint32_t lynx_char_from_i64(int64_t value);

/* Defined by the generated code: runs a lynx:threading `Thread` on a new thread. */
void lynx_run_thread(void *thread);

/* Threads, mutexes, atomics, and each thread's event loop (lynx:threading, lynx:core). */
void *lynx_thread_loop(void);
void lynx_thread_set_loop(void *loop);
void *lynx_thread_start(void *thread);
void lynx_thread_join(void *handle);
void *lynx_mutex_new(void);
void lynx_mutex_lock(void *mutex);
void lynx_mutex_unlock(void *mutex);
bool lynx_mutex_try_lock(void *mutex);
void *lynx_atomic_new(int64_t value);
int64_t lynx_atomic_get(void *cell);
void lynx_atomic_set(void *cell, int64_t value);
int64_t lynx_atomic_add(void *cell, int64_t delta);
bool lynx_atomic_compare_set(void *cell, int64_t expected, int64_t value);

/* Sockets (lynx:networking): operations start, then finish through lynx_net_poll. */
int64_t lynx_net_listen(lynx_str host, int32_t port);
int32_t lynx_net_port(int64_t socket);
int64_t lynx_net_accept(int64_t listener);
int64_t lynx_net_connect(lynx_str host, int32_t port);
int64_t lynx_net_receive(int64_t socket, int32_t max);
int64_t lynx_net_send(int64_t socket, lynx_str data);
int64_t lynx_net_send_bytes(int64_t socket, lynx_array *bytes);
int64_t lynx_net_poll(int64_t timeout);
lynx_str lynx_net_data(int64_t op);
lynx_array *lynx_net_data_bytes(int64_t op);
int64_t lynx_net_finish(int64_t op);
void lynx_net_close(int64_t socket);

/* Defined by the generated code: runs module initialization and `main`. */
int lynx_program_main(int argc, char **argv);

/* 8-, 16-, and 32-bit signed integers: computed exactly in 64 bits. */

#define LYNX_SMALL_SIGNED(N, T, UT, MIN, MAX)                                                    \
    static inline T lynx_add_##N(T a, T b) {                                                      \
        int64_t r = (int64_t)a + (int64_t)b;                                                       \
        if (r < MIN || r > MAX) lynx_overflow();                                                   \
        return (T)r;                                                                               \
    }                                                                                              \
    static inline T lynx_sub_##N(T a, T b) {                                                      \
        int64_t r = (int64_t)a - (int64_t)b;                                                       \
        if (r < MIN || r > MAX) lynx_overflow();                                                   \
        return (T)r;                                                                               \
    }                                                                                              \
    static inline T lynx_mul_##N(T a, T b) {                                                      \
        int64_t r = (int64_t)a * (int64_t)b;                                                       \
        if (r < MIN || r > MAX) lynx_overflow();                                                   \
        return (T)r;                                                                               \
    }                                                                                              \
    static inline T lynx_neg_##N(T a) {                                                           \
        if (a == MIN) lynx_overflow();                                                             \
        return (T)(-(int64_t)a);                                                                   \
    }                                                                                              \
    static inline T lynx_wadd_##N(T a, T b) { return (T)(UT)((uint64_t)(int64_t)a + (uint64_t)(int64_t)b); } \
    static inline T lynx_wsub_##N(T a, T b) { return (T)(UT)((uint64_t)(int64_t)a - (uint64_t)(int64_t)b); } \
    static inline T lynx_wmul_##N(T a, T b) { return (T)(UT)((uint64_t)(int64_t)a * (uint64_t)(int64_t)b); } \
    static inline T lynx_wneg_##N(T a) { return (T)(UT)(0u - (uint64_t)(int64_t)a); }               \
    static inline T lynx_div_##N(T a, T b) {                                                      \
        if (b == 0) lynx_division_by_zero();                                                       \
        if (a == MIN && b == -1) lynx_overflow();                                                  \
        return (T)(a / b);                                                                         \
    }                                                                                              \
    static inline T lynx_wdiv_##N(T a, T b) {                                                     \
        if (b == 0) lynx_division_by_zero();                                                       \
        if (a == MIN && b == -1) return a;                                                         \
        return (T)(a / b);                                                                         \
    }                                                                                              \
    static inline T lynx_rem_##N(T a, T b) {                                                      \
        if (b == 0) lynx_division_by_zero();                                                       \
        if (b == -1) return 0;                                                                     \
        return (T)(a % b);                                                                         \
    }                                                                                              \
    static inline T lynx_shl_##N(T a, int64_t count) {                                            \
        return (T)(UT)((UT)a << ((uint64_t)count & (sizeof(T) * 8 - 1)));                          \
    }                                                                                              \
    static inline T lynx_shr_##N(T a, int64_t count) {                                            \
        return (T)(a >> ((uint64_t)count & (sizeof(T) * 8 - 1)));                                   \
    }

LYNX_SMALL_SIGNED(i8, int8_t, uint8_t, INT8_MIN, INT8_MAX)
LYNX_SMALL_SIGNED(i16, int16_t, uint16_t, INT16_MIN, INT16_MAX)
LYNX_SMALL_SIGNED(i32, int32_t, uint32_t, INT32_MIN, INT32_MAX)

/* 64-bit signed integers: checked before the operation. */

static inline int64_t lynx_add_i64(int64_t a, int64_t b) {
    if ((b > 0 && a > INT64_MAX - b) || (b < 0 && a < INT64_MIN - b)) lynx_overflow();
    return a + b;
}
static inline int64_t lynx_sub_i64(int64_t a, int64_t b) {
    if ((b < 0 && a > INT64_MAX + b) || (b > 0 && a < INT64_MIN + b)) lynx_overflow();
    return a - b;
}
static inline int64_t lynx_mul_i64(int64_t a, int64_t b) {
    if (a > 0) {
        if (b > 0 ? a > INT64_MAX / b : b < INT64_MIN / a) lynx_overflow();
    } else if (a < 0) {
        if (b > 0 ? a < INT64_MIN / b : (b != 0 && b < INT64_MAX / a)) lynx_overflow();
    }
    return a * b;
}
static inline int64_t lynx_neg_i64(int64_t a) {
    if (a == INT64_MIN) lynx_overflow();
    return -a;
}
static inline int64_t lynx_wadd_i64(int64_t a, int64_t b) { return (int64_t)((uint64_t)a + (uint64_t)b); }
static inline int64_t lynx_wsub_i64(int64_t a, int64_t b) { return (int64_t)((uint64_t)a - (uint64_t)b); }
static inline int64_t lynx_wmul_i64(int64_t a, int64_t b) { return (int64_t)((uint64_t)a * (uint64_t)b); }
static inline int64_t lynx_wneg_i64(int64_t a) { return (int64_t)(0u - (uint64_t)a); }
static inline int64_t lynx_div_i64(int64_t a, int64_t b) {
    if (b == 0) lynx_division_by_zero();
    if (a == INT64_MIN && b == -1) lynx_overflow();
    return a / b;
}
static inline int64_t lynx_wdiv_i64(int64_t a, int64_t b) {
    if (b == 0) lynx_division_by_zero();
    if (a == INT64_MIN && b == -1) return a;
    return a / b;
}
static inline int64_t lynx_rem_i64(int64_t a, int64_t b) {
    if (b == 0) lynx_division_by_zero();
    if (b == -1) return 0;
    return a % b;
}
static inline int64_t lynx_shl_i64(int64_t a, int64_t count) {
    return (int64_t)((uint64_t)a << ((uint64_t)count & 63u));
}
static inline int64_t lynx_shr_i64(int64_t a, int64_t count) { return a >> ((uint64_t)count & 63u); }

/* Hashing (hashCode() of values that are not objects; the interpreter matches). */

static inline int32_t lynx_hash_u64(uint64_t bits) { return (int32_t)(uint32_t)(bits ^ (bits >> 32)); }
static inline int32_t lynx_hash_i64(int64_t value) { return lynx_hash_u64((uint64_t)value); }
static inline int32_t lynx_hash_f64(double value) {
    uint64_t bits;
    if (value == 0.0) {
        bits = 0; /* -0.0 equals 0.0 */
    } else if (value != value) {
        bits = 0x7ff8000000000000u; /* every NaN alike */
    } else {
        memcpy(&bits, &value, sizeof bits);
    }
    return lynx_hash_u64(bits);
}
static inline int32_t lynx_hash_str(lynx_str s) {
    uint32_t hash = 0x811c9dc5u;
    for (int64_t i = 0; i < s.len; i++) {
        hash ^= (uint8_t)s.data[i];
        hash *= 0x01000193u;
    }
    return (int32_t)hash;
}

/* Platform layer: runtime functions the standard library declares `native`.
 * They set a status instead of throwing; the Lynx wrappers turn it into exceptions. The
 * interpreter has the same functions (crates/lynx_ir/src/natives.rs). */

enum {
    LYNX_STATUS_OK = 0,
    LYNX_STATUS_NOT_FOUND = 1,
    LYNX_STATUS_PERMISSION = 2,
    LYNX_STATUS_EXISTS = 3,
    LYNX_STATUS_OTHER = 5,
    LYNX_STATUS_END_OF_FILE = 6,
    LYNX_STATUS_INVALID_FORMAT = 7
};

int32_t lynx_status(void);
lynx_str lynx_status_message(void);
lynx_str lynx_str_join(lynx_array *parts, lynx_str separator);
int64_t lynx_parse_long(lynx_str text);
double lynx_parse_double(lynx_str text);
lynx_str lynx_format_fixed(double value, int32_t decimals);
double lynx_math_sqrt(double x);
double lynx_math_sin(double x);
double lynx_math_cos(double x);
double lynx_math_tan(double x);
double lynx_math_asin(double x);
double lynx_math_acos(double x);
double lynx_math_atan(double x);
double lynx_math_atan2(double y, double x);
double lynx_math_exp(double x);
double lynx_math_log(double x);
double lynx_math_log10(double x);
double lynx_math_pow(double x, double y);
double lynx_math_floor(double x);
double lynx_math_ceil(double x);
double lynx_math_round(double x);
/* Milliseconds on a monotonic clock, and sleeping (the event loop's timers). */
int64_t lynx_time_ms(void);
void lynx_sleep_ms(int64_t milliseconds);
/* An environment variable, or "" with the status LYNX_STATUS_NOT_FOUND (lynx:system). */
lynx_str lynx_env_get(lynx_str name);
lynx_str lynx_fs_read(lynx_str path);
void lynx_fs_write(lynx_str path, lynx_str text, bool append);
bool lynx_fs_exists(lynx_str path);
bool lynx_fs_is_directory(lynx_str path);
int64_t lynx_fs_size(lynx_str path);
void lynx_fs_create_directory(lynx_str path);
void lynx_fs_delete(lynx_str path);
lynx_array *lynx_fs_list(lynx_str path);
lynx_array *lynx_fs_read_bytes(lynx_str path);
void lynx_fs_write_bytes(lynx_str path, lynx_array *bytes, bool append);
/* Binary data (lynx:bytes): ubyte[] and text, and the bits of floating-point numbers. */
lynx_array *lynx_bytes_from_text(lynx_str text);
lynx_str lynx_bytes_to_text(lynx_array *bytes, int32_t start, int32_t count);
int32_t lynx_float_bits(float value);
float lynx_float_from_bits(int32_t bits);
int64_t lynx_double_bits(double value);
double lynx_double_from_bits(int64_t bits);
lynx_str lynx_fs_temp_directory(void);
/* Runs a program with the arguments, sharing standard input, output, and error, and returns
 * its exit code; -1 with a status when it cannot be started (lynx:process). */
int32_t lynx_process_run(lynx_str program, lynx_array *arguments);
int32_t lynx_fs_open(lynx_str path, int32_t mode);
lynx_str lynx_fs_read_line(int32_t handle);
lynx_str lynx_fs_read_rest(int32_t handle);
void lynx_fs_write_handle(int32_t handle, lynx_str text);
void lynx_fs_close(int32_t handle);

/* string.chars(): a new character[]. */
lynx_array *lynx_str_chars(lynx_str s);

/* Checked arithmetic: the wrapped result, and whether it overflowed. */

#define LYNX_CHECKED_SMALL(N, T, WIDE, MIN, MAX)                                                 \
    static inline T lynx_cadd_##N(T a, T b, bool *o) { WIDE r = (WIDE)a + (WIDE)b; *o = r < MIN || r > MAX; return (T)r; } \
    static inline T lynx_csub_##N(T a, T b, bool *o) { WIDE r = (WIDE)a - (WIDE)b; *o = r < MIN || r > MAX; return (T)r; } \
    static inline T lynx_cmul_##N(T a, T b, bool *o) { WIDE r = (WIDE)a * (WIDE)b; *o = r < MIN || r > MAX; return (T)r; }

LYNX_CHECKED_SMALL(i8, int8_t, int64_t, INT8_MIN, INT8_MAX)
LYNX_CHECKED_SMALL(i16, int16_t, int64_t, INT16_MIN, INT16_MAX)
LYNX_CHECKED_SMALL(i32, int32_t, int64_t, INT32_MIN, INT32_MAX)
LYNX_CHECKED_SMALL(u8, uint8_t, int64_t, 0, UINT8_MAX)
LYNX_CHECKED_SMALL(u16, uint16_t, int64_t, 0, UINT16_MAX)
LYNX_CHECKED_SMALL(u32, uint32_t, int64_t, 0, UINT32_MAX)

static inline int64_t lynx_cadd_i64(int64_t a, int64_t b, bool *o) {
    *o = (b > 0 && a > INT64_MAX - b) || (b < 0 && a < INT64_MIN - b);
    return (int64_t)((uint64_t)a + (uint64_t)b);
}
static inline int64_t lynx_csub_i64(int64_t a, int64_t b, bool *o) {
    *o = (b < 0 && a > INT64_MAX + b) || (b > 0 && a < INT64_MIN + b);
    return (int64_t)((uint64_t)a - (uint64_t)b);
}
static inline int64_t lynx_cmul_i64(int64_t a, int64_t b, bool *o) {
    if (a > 0) {
        *o = b > 0 ? a > INT64_MAX / b : b < INT64_MIN / a;
    } else if (a < 0) {
        *o = b > 0 ? a < INT64_MIN / b : (b != 0 && b < INT64_MAX / a);
    } else {
        *o = false;
    }
    return (int64_t)((uint64_t)a * (uint64_t)b);
}
static inline uint64_t lynx_cadd_u64(uint64_t a, uint64_t b, bool *o) { uint64_t r = a + b; *o = r < a; return r; }
static inline uint64_t lynx_csub_u64(uint64_t a, uint64_t b, bool *o) { *o = b > a; return a - b; }
static inline uint64_t lynx_cmul_u64(uint64_t a, uint64_t b, bool *o) { *o = a != 0 && b > UINT64_MAX / a; return a * b; }

/* Unsigned integers. */

#define LYNX_UNSIGNED(N, T, MAX)                                                                  \
    static inline T lynx_add_##N(T a, T b) {                                                      \
        T r = (T)(a + b);                                                                          \
        if (r < a) lynx_overflow();                                                                \
        return r;                                                                                  \
    }                                                                                              \
    static inline T lynx_sub_##N(T a, T b) {                                                      \
        if (b > a) lynx_overflow();                                                                \
        return (T)(a - b);                                                                         \
    }                                                                                              \
    static inline T lynx_mul_##N(T a, T b) {                                                      \
        if (a != 0 && b > MAX / a) lynx_overflow();                                                \
        return (T)(a * b);                                                                         \
    }                                                                                              \
    static inline T lynx_wadd_##N(T a, T b) { return (T)((uint64_t)a + (uint64_t)b); }             \
    static inline T lynx_wsub_##N(T a, T b) { return (T)((uint64_t)a - (uint64_t)b); }             \
    static inline T lynx_wmul_##N(T a, T b) { return (T)((uint64_t)a * (uint64_t)b); }             \
    static inline T lynx_div_##N(T a, T b) {                                                      \
        if (b == 0) lynx_division_by_zero();                                                       \
        return (T)(a / b);                                                                         \
    }                                                                                              \
    static inline T lynx_wdiv_##N(T a, T b) { return lynx_div_##N(a, b); }                         \
    static inline T lynx_rem_##N(T a, T b) {                                                      \
        if (b == 0) lynx_division_by_zero();                                                       \
        return (T)(a % b);                                                                         \
    }                                                                                              \
    static inline T lynx_shl_##N(T a, int64_t count) {                                            \
        return (T)((uint64_t)a << ((uint64_t)count & (sizeof(T) * 8 - 1)));                        \
    }                                                                                              \
    static inline T lynx_shr_##N(T a, int64_t count) {                                            \
        return (T)(a >> ((uint64_t)count & (sizeof(T) * 8 - 1)));                                   \
    }

LYNX_UNSIGNED(u8, uint8_t, UINT8_MAX)
LYNX_UNSIGNED(u16, uint16_t, UINT16_MAX)
LYNX_UNSIGNED(u32, uint32_t, UINT32_MAX)
LYNX_UNSIGNED(u64, uint64_t, UINT64_MAX)

/* Floating point to integer: truncate toward zero, saturate, NaN becomes 0. */

#define LYNX_F2I(N, T, MIN, MAX)                                                                   \
    static inline T lynx_f2i_##N(double v) {                                                      \
        if (v != v) return 0;                                                                      \
        if (v <= (double)(MIN)) return MIN;                                                        \
        if (v >= (double)(MAX)) return MAX;                                                        \
        return (T)v;                                                                               \
    }

LYNX_F2I(i8, int8_t, INT8_MIN, INT8_MAX)
LYNX_F2I(i16, int16_t, INT16_MIN, INT16_MAX)
LYNX_F2I(i32, int32_t, INT32_MIN, INT32_MAX)
LYNX_F2I(i64, int64_t, INT64_MIN, INT64_MAX)
LYNX_F2I(u8, uint8_t, 0, UINT8_MAX)
LYNX_F2I(u16, uint16_t, 0, UINT16_MAX)
LYNX_F2I(u32, uint32_t, 0, UINT32_MAX)
LYNX_F2I(u64, uint64_t, 0, UINT64_MAX)

#endif /* LYNX_H */

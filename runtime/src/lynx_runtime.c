/*
 * The Lynx runtime, version 0 (docs/TASKS.md T5.2): program entry, strings, printing,
 * number formatting, and fatal errors.
 *
 * Its observable behaviour must match the IR interpreter (crates/lynx_ir/src/interp.rs):
 * the run tests execute every program through both and compare the output.
 *
 * Memory comes from a garbage collector: in LLVM builds (LYNX_GC), the runtime's own,
 * precise and generational (lynx_gc.c); in C backend builds, the Boehm-Demers-Weiser
 * collector (runtime/bdwgc), which finds pointers conservatively everywhere.
 */
/* POSIX functions (files and directories), which -std=c11 hides otherwise. On Windows,
 * the standard C functions without the CRT's `_s` variants' deprecation warnings. */
#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#if defined(LYNX_GC) && defined(__linux__)
/* MAP_ANONYMOUS, for the collector's memory. */
#define _DEFAULT_SOURCE
#endif
#if defined(__APPLE__)
/* POSIX alone hides macOS's own socket options, such as SO_NOSIGPIPE. */
#define _DARWIN_C_SOURCE
#endif
#elif !defined(_CRT_SECURE_NO_WARNINGS)
#define _CRT_SECURE_NO_WARNINGS
#endif
#if defined(_WIN32)
/* Before any header (gc.h includes windows.h): keeps out macros such as `interface`. */
#define WIN32_LEAN_AND_MEAN
#endif

#include "lynx.h"

#if !defined(LYNX_GC)
/* Threads (lynx:threading) register with the collector themselves. */
#ifndef GC_THREADS
#define GC_THREADS
#endif
#define GC_NO_THREAD_REDIRECTS
#include "gc.h"
#endif

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <errno.h>
#include <sys/types.h>
#include <sys/stat.h>

#if defined(_WIN32)
#include <winsock2.h>
#include <ws2tcpip.h>
#include <mswsock.h>
#include <direct.h>
#include <fcntl.h>
#include <io.h>
#include <wchar.h>
#include <windows.h>
#else
#include <dirent.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <spawn.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>
#if defined(__APPLE__)
#include <sys/event.h>
#else
#include <sys/epoll.h>
#endif
#endif

#if defined(LYNX_UNWIND) && !defined(_WIN32)
#include <unwind.h>
#endif

#if defined(_MSC_VER)
#define LYNX_THREAD_LOCAL __declspec(thread)
#else
#define LYNX_THREAD_LOCAL _Thread_local
#endif

/* Each thread's own state (Specification 21.3).
 * Exceptions, stack traces, the status of platform calls, and the event loop belong to a
 * thread. The state is memory outside the heap that the collector scans for the objects it
 * refers to, and is freed when the thread ends. */

#define LYNX_TRACE_MAX 4096

typedef struct lynx_thread_state {
    lynx_handler *handlers;
    void *exception;
    int32_t trace_depth;
    int32_t status_code;
    lynx_str status_text;
    /* lynx:core's event loop for this thread (`__eventLoop`), made on first use. */
    void *loop;
    /* The thread's sockets' pending operations (lynx:networking). */
    struct lynx_io *io;
#if defined(LYNX_UNWIND) && !defined(_WIN32)
    struct _Unwind_Exception unwind;
#endif
    const char *trace[LYNX_TRACE_MAX];
} lynx_thread_state;

LYNX_NORETURN static void lynx_fatal(const char *message);

#if defined(LYNX_GC)
#include "lynx_gc.c"
#endif

static LYNX_THREAD_LOCAL lynx_thread_state *lynx_state = NULL;

static lynx_thread_state *lynx_this_thread(void) {
    lynx_thread_state *state = lynx_state;
    if (state == NULL) {
#if defined(LYNX_GC)
        state = (lynx_thread_state *)calloc(1, sizeof(lynx_thread_state));
#else
        state = (lynx_thread_state *)GC_MALLOC_UNCOLLECTABLE(sizeof(lynx_thread_state));
#endif
        if (state == NULL) {
            fputs("Fatal error: out of memory\n", stderr);
            exit(1);
        }
        state->status_text.data = "";
#if defined(LYNX_GC)
        gc_thread_state(state, sizeof(lynx_thread_state));
#endif
        lynx_state = state;
    }
    return state;
}

#define lynx_handlers (lynx_this_thread()->handlers)
#define lynx_exception (lynx_this_thread()->exception)
#define lynx_trace (lynx_this_thread()->trace)
#define lynx_trace_depth (lynx_this_thread()->trace_depth)
#define status_code (lynx_this_thread()->status_code)
#define status_text (lynx_this_thread()->status_text)
#define lynx_unwind_exception (lynx_this_thread()->unwind)

/* A lock for the runtime's own shared state (the table of open files). */
#if defined(_WIN32)
static SRWLOCK lynx_lock = SRWLOCK_INIT;
#define LYNX_LOCK() AcquireSRWLockExclusive(&lynx_lock)
#define LYNX_UNLOCK() ReleaseSRWLockExclusive(&lynx_lock)
#else
static pthread_mutex_t lynx_lock = PTHREAD_MUTEX_INITIALIZER;
#define LYNX_LOCK() pthread_mutex_lock(&lynx_lock)
#define LYNX_UNLOCK() pthread_mutex_unlock(&lynx_lock)
#endif

LYNX_NORETURN static void lynx_fatal(const char *message) {
    fflush(stdout);
    fputs(message, stderr);
    fputc('\n', stderr);
    fflush(stderr);
    exit(1);
}

/* Runtime errors become lynx:core exceptions: 0 arithmetic, 1 overflow, 2 index out of
 * bounds, 3 null, 4 cast (see `__raise` in stdlib/core.lynx). */
enum { LYNX_ARITHMETIC, LYNX_OVERFLOW, LYNX_INDEX, LYNX_NULL, LYNX_CAST };

/* The message is copied: callers format it in a stack buffer. */
LYNX_NORETURN static void lynx_raise_text(int32_t kind, const char *message) {
    lynx_raise(kind, lynx_str_concat(lynx_str_lit(message, (int64_t)strlen(message)),
                                     lynx_str_lit("", 0)));
}

void lynx_overflow(void) { lynx_raise_text(LYNX_OVERFLOW, "integer overflow"); }

void lynx_division_by_zero(void) { lynx_raise_text(LYNX_ARITHMETIC, "division by zero"); }

void lynx_unreachable(void) { lynx_fatal("Internal error: reached unreachable code"); }

void lynx_null_exception(void) { lynx_raise_text(LYNX_NULL, "the value is null"); }

#if defined(LYNX_GC)
static char *lynx_alloc(size_t size) { return (char *)gc_alloc(size, GC_ATOMIC, NULL); }

void *lynx_alloc_object(size_t size) { return gc_alloc(size, GC_CONSERVATIVE, NULL); }

int64_t lynx_heap_size(void) { return (int64_t)gc_heap; }

/* Memory without pointers (mutexes, atomic cells). */
static void *lynx_alloc_atomic(size_t size) { return gc_alloc(size, GC_ATOMIC, NULL); }
#else
/* Memory for string bytes: the collector does not scan it for pointers. */
static char *lynx_alloc(size_t size) {
    char *memory = (char *)GC_MALLOC_ATOMIC(size == 0 ? 1 : size);
    if (memory == NULL) {
        lynx_fatal("Fatal error: out of memory");
    }
    return memory;
}

void *lynx_alloc_object(size_t size) {
    void *memory = GC_MALLOC(size == 0 ? 1 : size);
    if (memory == NULL) {
        lynx_fatal("Fatal error: out of memory");
    }
    return memory;
}

int64_t lynx_heap_size(void) { return (int64_t)GC_get_heap_size(); }

static void *lynx_alloc_atomic(size_t size) {
    void *memory = GC_MALLOC_ATOMIC(size);
    if (memory == NULL) lynx_fatal("Fatal error: out of memory");
    return memory;
}

void lynx_gc_remember(void *object) { (void)object; }
void lynx_gc_store(void *object, void *value) {
    (void)object;
    (void)value;
}

/* Boehm scans the executable's data itself. */
void lynx_gc_add_roots(void *start, int64_t size) {
    (void)start;
    (void)size;
}
#endif

LYNX_NORETURN static void lynx_out_of_memory(void) { lynx_fatal("Fatal error: out of memory"); }

void *lynx_new(const lynx_class *klass) {
#if defined(LYNX_GC)
    return gc_alloc(klass->size, GC_OBJECT, klass);
#else
    lynx_object *object = (lynx_object *)lynx_alloc_object(klass->size);
    object->klass = klass;
    return object;
#endif
}

static int32_t lynx_last_hash = 0;

/* Objects are numbered when their hash is first asked for: a number for every new object
 * would make all threads that allocate write to one place. */
int32_t lynx_identity_hash(void *object) {
#if defined(_WIN32)
    volatile LONG *hash = (volatile LONG *)&((lynx_object *)object)->hash;
    if (*hash == 0) {
        InterlockedCompareExchange(hash, InterlockedIncrement((volatile LONG *)&lynx_last_hash), 0);
    }
    return (int32_t)*hash;
#else
    int32_t *hash = &((lynx_object *)object)->hash;
    int32_t value = __atomic_load_n(hash, __ATOMIC_RELAXED);
    if (value != 0) return value;
    int32_t next = __atomic_add_fetch(&lynx_last_hash, 1, __ATOMIC_RELAXED);
    /* Another thread may have been first: `value` is then its number. */
    bool first = __atomic_compare_exchange_n(hash, &value, next, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED);
    return first ? next : value;
#endif
}

/* A linear search: classes implement few interfaces. */
lynx_fn lynx_interface_method(void *object, int32_t interface, int32_t slot) {
    const lynx_class *klass = ((const lynx_object *)object)->klass;
    for (int32_t i = 0; i < klass->itable_count; i++) {
        if (klass->itables[i].interface == interface) {
            return klass->itables[i].methods[slot];
        }
    }
    lynx_unreachable();
}

lynx_str lynx_str_lit(const char *data, int64_t len) {
    lynx_str s;
    s.data = data;
    s.len = len;
    return s;
}

static lynx_str lynx_str_copy(const char *data, size_t len) {
    char *memory = lynx_alloc(len);
    memcpy(memory, data, len);
    return lynx_str_lit(memory, (int64_t)len);
}

lynx_str lynx_str_concat(lynx_str a, lynx_str b) {
    size_t len = (size_t)a.len + (size_t)b.len;
    char *memory = lynx_alloc(len);
    if (a.len > 0) memcpy(memory, a.data, (size_t)a.len);
    if (b.len > 0) memcpy(memory + a.len, b.data, (size_t)b.len);
    return lynx_str_lit(memory, (int64_t)len);
}

bool lynx_str_eq(lynx_str a, lynx_str b) {
    return a.len == b.len && (a.len == 0 || memcmp(a.data, b.data, (size_t)a.len) == 0);
}

lynx_str lynx_str_from_i64(int64_t value) {
    char buffer[32];
    int len = snprintf(buffer, sizeof buffer, "%" PRId64, value);
    return lynx_str_copy(buffer, (size_t)len);
}

lynx_str lynx_str_from_u64(uint64_t value) {
    char buffer[32];
    int len = snprintf(buffer, sizeof buffer, "%" PRIu64, value);
    return lynx_str_copy(buffer, (size_t)len);
}

/*
 * ----- Text of floating-point numbers (Specification 4.3) -----
 *
 * The shortest decimal digits that read back as the same value, computed exactly with
 * big integers (the "free-format" algorithm of Burger and Dybvig) instead of printf,
 * whose output differs between C libraries. The interpreter gets the same digits from
 * Rust's shortest formatting (crates/lynx_ir/src/interp.rs, format_float).
 */

#define LYNX_BIG_WORDS 80 /* 2560 bits: more than the 1140 bits any double needs */

typedef struct {
    uint32_t w[LYNX_BIG_WORDS]; /* little-endian 32-bit words */
    int n;                      /* words in use; the top word is non-zero */
} lynx_big;

static void big_trim(lynx_big *b) {
    while (b->n > 0 && b->w[b->n - 1] == 0) b->n--;
}

static void big_set(lynx_big *b, uint64_t value) {
    b->w[0] = (uint32_t)value;
    b->w[1] = (uint32_t)(value >> 32);
    b->n = 2;
    big_trim(b);
}

static void big_mul_small(lynx_big *b, uint32_t factor) {
    uint64_t carry = 0;
    for (int i = 0; i < b->n; i++) {
        uint64_t t = (uint64_t)b->w[i] * factor + carry;
        b->w[i] = (uint32_t)t;
        carry = t >> 32;
    }
    if (carry != 0) b->w[b->n++] = (uint32_t)carry;
}

static void big_mul_pow10(lynx_big *b, int power) {
    for (; power >= 9; power -= 9) big_mul_small(b, 1000000000u);
    for (; power > 0; power--) big_mul_small(b, 10u);
}

static void big_shl(lynx_big *b, int bits) {
    if (b->n == 0) return;
    int words = bits / 32;
    int rest = bits % 32;
    if (words > 0) {
        for (int i = b->n - 1; i >= 0; i--) b->w[i + words] = b->w[i];
        for (int i = 0; i < words; i++) b->w[i] = 0;
        b->n += words;
    }
    if (rest > 0) {
        uint32_t carry = 0;
        for (int i = 0; i < b->n; i++) {
            uint32_t next = b->w[i] >> (32 - rest);
            b->w[i] = (b->w[i] << rest) | carry;
            carry = next;
        }
        if (carry != 0) b->w[b->n++] = carry;
    }
}

static int big_cmp(const lynx_big *a, const lynx_big *b) {
    if (a->n != b->n) return a->n < b->n ? -1 : 1;
    for (int i = a->n - 1; i >= 0; i--) {
        if (a->w[i] != b->w[i]) return a->w[i] < b->w[i] ? -1 : 1;
    }
    return 0;
}

static void big_add(lynx_big *result, const lynx_big *a, const lynx_big *b) {
    int n = a->n > b->n ? a->n : b->n;
    uint64_t carry = 0;
    for (int i = 0; i < n; i++) {
        uint64_t t = carry;
        if (i < a->n) t += a->w[i];
        if (i < b->n) t += b->w[i];
        result->w[i] = (uint32_t)t;
        carry = t >> 32;
    }
    result->n = n;
    if (carry != 0) result->w[result->n++] = (uint32_t)carry;
}

/* a -= b, where a >= b. */
static void big_sub(lynx_big *a, const lynx_big *b) {
    int64_t borrow = 0;
    for (int i = 0; i < a->n; i++) {
        int64_t t = (int64_t)a->w[i] - borrow - (i < b->n ? (int64_t)b->w[i] : 0);
        borrow = t < 0;
        a->w[i] = (uint32_t)(t + (borrow ? ((int64_t)1 << 32) : 0));
    }
    big_trim(a);
}

/*
 * Shortest digits for value = mantissa * 2^exponent (> 0). Writes the digits and returns
 * their count; *point is the scientific exponent of the first digit (1.5e3 has point 3).
 * hidden is the implicit leading mantissa bit and min_exponent the subnormal exponent.
 */
static int lynx_shortest_digits(uint64_t mantissa, int exponent, uint64_t hidden, int min_exponent, double approx,
                                char *digits, int *point) {
    lynx_big r, s, plus, minus, high;
    bool even = (mantissa & 1u) == 0; /* round-to-even makes the boundaries inclusive */
    bool unequal_gaps = mantissa == hidden && exponent > min_exponent;
    if (exponent >= 0) {
        big_set(&r, mantissa);
        big_shl(&r, exponent + (unequal_gaps ? 2 : 1));
        big_set(&s, unequal_gaps ? 4u : 2u);
        big_set(&plus, 1u);
        big_shl(&plus, exponent + (unequal_gaps ? 1 : 0));
        big_set(&minus, 1u);
        big_shl(&minus, exponent);
    } else {
        big_set(&r, mantissa);
        big_shl(&r, unequal_gaps ? 2 : 1);
        big_set(&s, 1u);
        big_shl(&s, (unequal_gaps ? 2 : 1) - exponent);
        big_set(&plus, unequal_gaps ? 2u : 1u);
        big_set(&minus, 1u);
    }

    /* Scale by 10^k so the digits start right after the decimal point. The estimate is
       one below the true k at most, and the loop below corrects it upward. */
    int k = (int)ceil(log10(approx)) - 1;
    if (k >= 0) {
        big_mul_pow10(&s, k);
    } else {
        big_mul_pow10(&r, -k);
        big_mul_pow10(&plus, -k);
        big_mul_pow10(&minus, -k);
    }
    for (;;) {
        big_add(&high, &r, &plus);
        int c = big_cmp(&high, &s);
        if (even ? c < 0 : c <= 0) break;
        big_mul_small(&s, 10u);
        k++;
    }

    int count = 0;
    for (;;) {
        big_mul_small(&r, 10u);
        big_mul_small(&plus, 10u);
        big_mul_small(&minus, 10u);
        big_trim(&r);
        int digit = 0;
        while (big_cmp(&r, &s) >= 0) {
            big_sub(&r, &s);
            digit++;
        }
        int low_cmp = big_cmp(&r, &minus);
        big_add(&high, &r, &plus);
        int high_cmp = big_cmp(&high, &s);
        bool low = even ? low_cmp <= 0 : low_cmp < 0;
        bool up = even ? high_cmp >= 0 : high_cmp > 0;
        if (!low && !up) {
            digits[count++] = (char)('0' + digit);
            continue;
        }
        if (low && up) {
            lynx_big twice = r;
            big_mul_small(&twice, 2u);
            up = big_cmp(&twice, &s) >= 0; /* the closer of digit and digit + 1 */
        }
        digits[count++] = (char)('0' + digit + (up ? 1 : 0));
        break;
    }
    *point = k - 1;
    return count;
}

/* Plain decimal for 1e-7 <= |value| < 1e21, scientific otherwise; ".0" on whole numbers. */
static lynx_str lynx_layout_float(bool negative, const char *digits, int count, int point) {
    char buffer[64];
    int len = 0;
    if (negative) buffer[len++] = '-';
    if (point >= -7 && point < 21) {
        int before = point + 1; /* digits before the decimal point */
        if (before <= 0) {
            buffer[len++] = '0';
            buffer[len++] = '.';
            for (int i = 0; i < -before; i++) buffer[len++] = '0';
            for (int i = 0; i < count; i++) buffer[len++] = digits[i];
        } else if (before >= count) {
            for (int i = 0; i < count; i++) buffer[len++] = digits[i];
            for (int i = count; i < before; i++) buffer[len++] = '0';
            buffer[len++] = '.';
            buffer[len++] = '0';
        } else {
            for (int i = 0; i < before; i++) buffer[len++] = digits[i];
            buffer[len++] = '.';
            for (int i = before; i < count; i++) buffer[len++] = digits[i];
        }
    } else {
        buffer[len++] = digits[0];
        buffer[len++] = '.';
        if (count == 1) buffer[len++] = '0';
        for (int i = 1; i < count; i++) buffer[len++] = digits[i];
        len += snprintf(buffer + len, sizeof buffer - (size_t)len, "e%d", point);
    }
    return lynx_str_copy(buffer, (size_t)len);
}

static lynx_str lynx_format_special(double value, bool negative) {
    if (value != value) return lynx_str_lit("NaN", 3);
    if (value == INFINITY || value == -INFINITY) {
        return negative ? lynx_str_lit("-Infinity", 9) : lynx_str_lit("Infinity", 8);
    }
    return negative ? lynx_str_lit("-0.0", 4) : lynx_str_lit("0.0", 3);
}

lynx_str lynx_str_from_f64(double value) {
    uint64_t bits;
    memcpy(&bits, &value, sizeof bits);
    bool negative = (bits >> 63) != 0;
    if (value != value || value == 0.0 || value == INFINITY || value == -INFINITY) {
        return lynx_format_special(value, negative);
    }
    int biased = (int)((bits >> 52) & 0x7FF);
    uint64_t fraction = bits & ((UINT64_C(1) << 52) - 1);
    uint64_t mantissa = biased == 0 ? fraction : fraction | (UINT64_C(1) << 52);
    int exponent = (biased == 0 ? 1 : biased) - 1075;
    char digits[32];
    int point;
    int count = lynx_shortest_digits(mantissa, exponent, UINT64_C(1) << 52, -1074, fabs(value), digits, &point);
    return lynx_layout_float(negative, digits, count, point);
}

lynx_str lynx_str_from_f32(float value) {
    uint32_t bits;
    memcpy(&bits, &value, sizeof bits);
    bool negative = (bits >> 31) != 0;
    double wide = (double)value;
    if (wide != wide || wide == 0.0 || wide == INFINITY || wide == -INFINITY) {
        return lynx_format_special(wide, negative);
    }
    int biased = (int)((bits >> 23) & 0xFF);
    uint32_t fraction = bits & ((1u << 23) - 1);
    uint64_t mantissa = biased == 0 ? fraction : fraction | (1u << 23);
    int exponent = (biased == 0 ? 1 : biased) - 150;
    char digits[16];
    int point;
    int count = lynx_shortest_digits(mantissa, exponent, 1u << 23, -149, fabs(wide), digits, &point);
    return lynx_layout_float(negative, digits, count, point);
}

lynx_str lynx_str_from_bool(bool value) {
    return value ? lynx_str_lit("true", 4) : lynx_str_lit("false", 5);
}

lynx_str lynx_str_from_char(uint32_t c) {
    char buffer[4];
    size_t len;
    if (c < 0x80) {
        buffer[0] = (char)c;
        len = 1;
    } else if (c < 0x800) {
        buffer[0] = (char)(0xC0 | (c >> 6));
        buffer[1] = (char)(0x80 | (c & 0x3F));
        len = 2;
    } else if (c < 0x10000) {
        buffer[0] = (char)(0xE0 | (c >> 12));
        buffer[1] = (char)(0x80 | ((c >> 6) & 0x3F));
        buffer[2] = (char)(0x80 | (c & 0x3F));
        len = 3;
    } else {
        buffer[0] = (char)(0xF0 | (c >> 18));
        buffer[1] = (char)(0x80 | ((c >> 12) & 0x3F));
        buffer[2] = (char)(0x80 | ((c >> 6) & 0x3F));
        buffer[3] = (char)(0x80 | (c & 0x3F));
        len = 4;
    }
    return lynx_str_copy(buffer, len);
}

uint32_t lynx_char_from_i64(int64_t value) {
    bool valid = value >= 0 && value <= 0x10FFFF && !(value >= 0xD800 && value <= 0xDFFF);
    return valid ? (uint32_t)value : 0xFFFDu;
}

/* String methods: same behaviour as string_op in crates/lynx_ir/src/interp.rs. */

int32_t lynx_str_length(lynx_str s) { return (int32_t)s.len; }

bool lynx_str_is_empty(lynx_str s) { return s.len == 0; }

static bool lynx_is_space(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' || c == '\f';
}

lynx_str lynx_str_trim(lynx_str s) {
    int64_t start = 0;
    int64_t end = s.len;
    while (start < end && lynx_is_space(s.data[start])) start++;
    while (end > start && lynx_is_space(s.data[end - 1])) end--;
    return lynx_str_lit(s.data + start, end - start);
}

static lynx_str lynx_str_map_ascii(lynx_str s, bool upper) {
    char *memory = lynx_alloc((size_t)s.len);
    for (int64_t i = 0; i < s.len; i++) {
        char c = s.data[i];
        if (upper && c >= 'a' && c <= 'z') c = (char)(c - 'a' + 'A');
        if (!upper && c >= 'A' && c <= 'Z') c = (char)(c - 'A' + 'a');
        memory[i] = c;
    }
    return lynx_str_lit(memory, s.len);
}

lynx_str lynx_str_to_upper(lynx_str s) { return lynx_str_map_ascii(s, true); }

lynx_str lynx_str_to_lower(lynx_str s) { return lynx_str_map_ascii(s, false); }

int32_t lynx_str_index_of(lynx_str s, lynx_str needle) {
    if (needle.len == 0) return 0;
    for (int64_t i = 0; i + needle.len <= s.len; i++) {
        if (memcmp(s.data + i, needle.data, (size_t)needle.len) == 0) return (int32_t)i;
    }
    return -1;
}

bool lynx_str_contains(lynx_str s, lynx_str needle) { return lynx_str_index_of(s, needle) >= 0; }

int32_t lynx_str_compare(lynx_str a, lynx_str b) {
    int64_t shorter = a.len < b.len ? a.len : b.len;
    int order = shorter > 0 ? memcmp(a.data, b.data, (size_t)shorter) : 0;
    if (order == 0) return a.len < b.len ? -1 : (a.len > b.len ? 1 : 0);
    return order < 0 ? -1 : 1;
}

bool lynx_str_starts_with(lynx_str s, lynx_str prefix) {
    return prefix.len <= s.len && (prefix.len == 0 || memcmp(s.data, prefix.data, (size_t)prefix.len) == 0);
}

bool lynx_str_ends_with(lynx_str s, lynx_str suffix) {
    return suffix.len <= s.len &&
           (suffix.len == 0 || memcmp(s.data + s.len - suffix.len, suffix.data, (size_t)suffix.len) == 0);
}

/* A byte offset that does not split a UTF-8 sequence. */
static bool lynx_is_boundary(lynx_str s, int64_t index) {
    return index == s.len || (((unsigned char)s.data[index]) & 0xC0) != 0x80;
}

lynx_str lynx_str_substring(lynx_str s, int32_t start, int32_t end) {
    char message[160];
    if (start < 0 || end > s.len || start > end) {
        snprintf(message, sizeof message,
                 "substring(%" PRId32 ", %" PRId32 ") is out of range for a string of length %" PRId64,
                 start, end, s.len);
        lynx_raise_text(LYNX_INDEX, message);
    }
    if (!lynx_is_boundary(s, start) || !lynx_is_boundary(s, end)) {
        snprintf(message, sizeof message,
                 "substring(%" PRId32 ", %" PRId32 ") does not start and end at character boundaries",
                 start, end);
        lynx_raise_text(LYNX_INDEX, message);
    }
    return lynx_str_lit(s.data + start, (int64_t)end - start);
}

lynx_array *lynx_new_array(int32_t length, size_t element_size) {
    if (length < 0) {
        char message[96];
        snprintf(message, sizeof message,
                 "array length %" PRId32 " is negative", length);
        lynx_raise_text(LYNX_INDEX, message);
    }
    lynx_array *array =
        (lynx_array *)lynx_alloc_object(sizeof(lynx_array) + (size_t)length * element_size);
    array->length = length;
    return array;
}

lynx_array *lynx_new_array_of(int32_t length, size_t element_size, const lynx_layout *layout) {
    if (length < 0) return lynx_new_array(length, element_size);
    size_t size = sizeof(lynx_array) + (size_t)length * element_size;
#if defined(LYNX_GC)
    lynx_array *array = (lynx_array *)(layout == NULL ? gc_alloc(size, GC_ATOMIC, NULL)
                                                      : gc_alloc(size, GC_ARRAY, layout));
#else
    lynx_array *array = (lynx_array *)(layout == NULL ? lynx_alloc_atomic(size)
                                                      : lynx_alloc_object(size));
#endif
    array->length = length;
    array->layout = layout;
    return array;
}

lynx_array *lynx_new_array_unset(int32_t length, size_t element_size, const lynx_layout *layout) {
#if defined(LYNX_GC)
    if (length >= 0 && layout == NULL) {
        size_t bytes = (size_t)length * element_size;
        lynx_array *array =
            (lynx_array *)gc_alloc(sizeof(lynx_array) + bytes, GC_ATOMIC, &gc_unset);
        array->length = length;
        array->layout = NULL;
        /* Stress tests show up code that reads an element it did not set. */
        if (gc_stress > 0) memset(LYNX_ARRAY_DATA(array), 0xA5, bytes);
        return array;
    }
#endif
    return lynx_new_array_of(length, element_size, layout);
}

void lynx_index_out_of_bounds(int32_t index, int32_t length) {
    char message[128];
    snprintf(message, sizeof message,
             "index %" PRId32 " is out of range for an array of length %" PRId32, index, length);
    lynx_raise_text(LYNX_INDEX, message);
}

static void lynx_check_range(const lynx_array *array, int32_t start, int32_t count) {
    if (start >= 0 && count >= 0 && (int64_t)start + count <= array->length) return;
    char message[128];
    snprintf(message, sizeof message,
             "cannot copy %" PRId32 " elements at index %" PRId32 " of an array of length %" PRId32,
             count, start, array->length);
    lynx_raise_text(LYNX_INDEX, message);
}

void lynx_array_copy(const lynx_array *from, int32_t start, lynx_array *to, int32_t at,
                     int32_t count, size_t element_size) {
    lynx_check_range(from, start, count);
    lynx_check_range(to, at, count);
#if defined(LYNX_GC)
    /* One write barrier for the whole array. */
    if (((gc_header *)to - 1)->barrier) lynx_gc_remember(to);
    GC_COMPILER_FENCE();
#endif
    memmove((char *)LYNX_ARRAY_DATA(to) + (size_t)at * element_size,
            (const char *)LYNX_ARRAY_DATA(from) + (size_t)start * element_size,
            (size_t)count * element_size);
#if defined(LYNX_GC)
    /* Again: a collection during the copy has forgotten the array, and has not seen what was
     * copied after it. */
    GC_COMPILER_FENCE();
    if (GC_READ(uint8_t, ((gc_header *)to - 1)->barrier)) lynx_gc_remember(to);
#endif
}

lynx_array *lynx_args(int argc, char **argv) {
    int32_t count = argc > 1 ? (int32_t)(argc - 1) : 0;
    lynx_array *args = lynx_new_array(count, sizeof(lynx_str));
    lynx_str *data = (lynx_str *)LYNX_ARRAY_DATA(args);
    for (int32_t i = 0; i < count; i++) {
        const char *arg = argv[i + 1];
        data[i] = lynx_str_lit(arg, (int64_t)strlen(arg));
    }
    return args;
}

lynx_array *lynx_str_chars(lynx_str s) {
    int32_t count = 0;
    for (int64_t i = 0; i < s.len; i++) {
        if (((uint8_t)s.data[i] & 0xC0) != 0x80) count++;
    }
    lynx_array *array = lynx_new_array(count, sizeof(uint32_t));
    uint32_t *out = (uint32_t *)LYNX_ARRAY_DATA(array);
    int32_t n = 0;
    for (int64_t i = 0; i < s.len;) {
        uint8_t b = (uint8_t)s.data[i];
        uint32_t c;
        int extra;
        if (b < 0x80) { c = b; extra = 0; }
        else if (b < 0xE0) { c = b & 0x1F; extra = 1; }
        else if (b < 0xF0) { c = b & 0x0F; extra = 2; }
        else { c = b & 0x07; extra = 3; }
        for (int k = 1; k <= extra && i + k < s.len; k++) c = (c << 6) | ((uint8_t)s.data[i + k] & 0x3F);
        out[n++] = c;
        i += 1 + extra;
    }
    return array;
}

bool lynx_is_class(void *object, const lynx_class *klass) {
    if (object == NULL) return false;
    for (const lynx_class *c = ((const lynx_object *)object)->klass; c != NULL; c = c->parent) {
        if (c == klass) return true;
    }
    return false;
}

bool lynx_is_interface(void *object, int32_t interface) {
    if (object == NULL) return false;
    const lynx_class *klass = ((const lynx_object *)object)->klass;
    for (int32_t i = 0; i < klass->itable_count; i++) {
        if (klass->itables[i].interface == interface) return true;
    }
    return false;
}

LYNX_NORETURN static void lynx_cast_failed(void *object, lynx_str target) {
    lynx_str name = ((const lynx_object *)object)->klass->name;
    char message[512];
    snprintf(message, sizeof message, "%.*s cannot be cast to %.*s", (int)name.len, name.data,
             (int)target.len, target.data);
    lynx_raise_text(LYNX_CAST, message);
}

void lynx_cast_class(void *object, const lynx_class *klass) {
    if (!lynx_is_class(object, klass)) lynx_cast_failed(object, klass->name);
}

void lynx_cast_interface(void *object, int32_t interface, lynx_str target) {
    if (!lynx_is_interface(object, interface)) lynx_cast_failed(object, target);
}

/* Exceptions (Specification 20): a stack of setjmp handlers. */


/* The running functions, for stack traces (each thread's own: `lynx_trace`); deeper calls
 * are counted but not named. */

void lynx_push_handler(lynx_handler *handler) {
    handler->previous = lynx_handlers;
    handler->trace_depth = lynx_trace_depth;
    lynx_handlers = handler;
}

void lynx_pop_handler(void) { lynx_handlers = lynx_handlers->previous; }

#if !defined(LYNX_UNWIND)
void lynx_throw(void *exception) {
    lynx_handler *handler = lynx_handlers;
    if (handler == NULL) {
        lynx_fatal("Uncaught exception");
    }
    lynx_handlers = handler->previous;
    lynx_exception = exception;
    lynx_trace_depth = handler->trace_depth;
    longjmp(handler->jump, 1);
}
#elif defined(_WIN32)
/* Zero-cost exceptions for the LLVM backend on Windows (docs/TASKS.md T18.4): a throw is
 * an SEH exception with Lynx's code, which the generated code catches with `__except`-style
 * handlers whose filter is `lynx_seh_filter`. */
#define LYNX_SEH_CODE 0xE04C594Eu /* 'LYN' */

void lynx_throw(void *exception) {
    lynx_exception = exception;
    RaiseException(LYNX_SEH_CODE, EXCEPTION_NONCONTINUABLE, 0, NULL);
    lynx_fatal("Uncaught exception");
}

LONG lynx_seh_filter(EXCEPTION_POINTERS *pointers, void *frame) {
    (void)frame;
    return pointers->ExceptionRecord->ExceptionCode == LYNX_SEH_CODE ? EXCEPTION_EXECUTE_HANDLER
                                                                      : EXCEPTION_CONTINUE_SEARCH;
}
#else
/* Zero-cost exceptions for the LLVM backend elsewhere (docs/TASKS.md T18.4): the Itanium
 * C++ ABI's unwinder, with this personality function. Every landing pad the LLVM backend
 * emits catches every Lynx exception, so the personality only finds the landing pad of the
 * call site that threw; it never compares types. */
#define LYNX_EXCEPTION_CLASS 0x4C594E584C594E58ull /* "LYNXLYNX" */
#define DW_EH_PE_omit 0xff


void lynx_throw(void *exception) {
    lynx_exception = exception;
    memset(&lynx_unwind_exception, 0, sizeof lynx_unwind_exception);
    lynx_unwind_exception.exception_class = LYNX_EXCEPTION_CLASS;
    _Unwind_RaiseException(&lynx_unwind_exception);
    lynx_fatal("Uncaught exception");
}

static uintptr_t lynx_uleb128(const uint8_t **p) {
    uintptr_t result = 0;
    unsigned shift = 0;
    uint8_t byte;
    do {
        byte = *(*p)++;
        result |= (uintptr_t)(byte & 0x7f) << shift;
        shift += 7;
    } while (byte & 0x80);
    return result;
}

static intptr_t lynx_sleb128(const uint8_t **p) {
    uintptr_t result = 0;
    unsigned shift = 0;
    uint8_t byte;
    do {
        byte = *(*p)++;
        result |= (uintptr_t)(byte & 0x7f) << shift;
        shift += 7;
    } while (byte & 0x80);
    if ((byte & 0x40) && shift < sizeof(result) * 8) result |= ~(uintptr_t)0 << shift;
    return (intptr_t)result;
}

/* A DWARF exception-header pointer (DW_EH_PE_*): its format, then how it is applied. */
static uintptr_t lynx_encoded(const uint8_t **p, uint8_t encoding) {
    const uint8_t *start = *p;
    uintptr_t value;
    switch (encoding & 0x0f) {
    case 0x00: memcpy(&value, *p, sizeof value); *p += sizeof value; break;
    case 0x01: value = lynx_uleb128(p); break;
    case 0x02: { uint16_t v; memcpy(&v, *p, 2); *p += 2; value = v; break; }
    case 0x03: { uint32_t v; memcpy(&v, *p, 4); *p += 4; value = v; break; }
    case 0x04: { uint64_t v; memcpy(&v, *p, 8); *p += 8; value = (uintptr_t)v; break; }
    case 0x09: value = (uintptr_t)lynx_sleb128(p); break;
    case 0x0a: { int16_t v; memcpy(&v, *p, 2); *p += 2; value = (uintptr_t)(intptr_t)v; break; }
    case 0x0b: { int32_t v; memcpy(&v, *p, 4); *p += 4; value = (uintptr_t)(intptr_t)v; break; }
    case 0x0c: { int64_t v; memcpy(&v, *p, 8); *p += 8; value = (uintptr_t)v; break; }
    default: lynx_fatal("Internal error: unsupported exception table encoding");
    }
    if (value != 0) {
        if ((encoding & 0x70) == 0x10) value += (uintptr_t)start; /* pc-relative */
        if (encoding & 0x80) value = *(const uintptr_t *)value;   /* indirect */
    }
    return value;
}

_Unwind_Reason_Code lynx_personality(int version, _Unwind_Action actions, uint64_t exception_class,
                                     struct _Unwind_Exception *exception,
                                     struct _Unwind_Context *context) {
    if (version != 1) return _URC_FATAL_PHASE1_ERROR;
    const uint8_t *lsda = (const uint8_t *)_Unwind_GetLanguageSpecificData(context);
    if (lsda == NULL || exception_class != LYNX_EXCEPTION_CLASS) return _URC_CONTINUE_UNWIND;
    uintptr_t function = _Unwind_GetRegionStart(context);
    uintptr_t ip = _Unwind_GetIP(context) - 1;
    uint8_t lp_encoding = *lsda++;
    uintptr_t lp_start = lp_encoding == DW_EH_PE_omit ? function : lynx_encoded(&lsda, lp_encoding);
    if (*lsda++ != DW_EH_PE_omit) lynx_uleb128(&lsda); /* type table offset */
    uint8_t site_encoding = *lsda++;
    uintptr_t table_length = lynx_uleb128(&lsda);
    const uint8_t *end = lsda + table_length;
    while (lsda < end) {
        uintptr_t start = lynx_encoded(&lsda, site_encoding);
        uintptr_t length = lynx_encoded(&lsda, site_encoding);
        uintptr_t landing_pad = lynx_encoded(&lsda, site_encoding);
        lynx_uleb128(&lsda); /* action */
        if (ip < function + start) break;
        if (ip >= function + start + length) continue;
        if (landing_pad == 0) return _URC_CONTINUE_UNWIND;
        if (actions & _UA_SEARCH_PHASE) return _URC_HANDLER_FOUND;
        _Unwind_SetGR(context, __builtin_eh_return_data_regno(0), (uintptr_t)exception);
        _Unwind_SetGR(context, __builtin_eh_return_data_regno(1), 1);
        _Unwind_SetIP(context, lp_start + landing_pad);
        return _URC_INSTALL_CONTEXT;
    }
    return _URC_CONTINUE_UNWIND;
}
#endif

void *lynx_caught(void) { return lynx_exception; }

void lynx_trace_push(const char *name) {
    if (lynx_trace_depth >= 0 && lynx_trace_depth < LYNX_TRACE_MAX) {
        lynx_trace[lynx_trace_depth] = name;
    }
    lynx_trace_depth++;
}

void lynx_trace_pop(void) { lynx_trace_depth--; }

/* The LLVM backend's handlers (no handler stack): the depth when a `try` starts, and
 * putting it back when the handler catches. */
int32_t lynx_trace_mark(void) { return lynx_trace_depth; }
void lynx_trace_reset(int32_t depth) { lynx_trace_depth = depth; }

static bool lynx_ends_with(const char *text, const char *suffix) {
    size_t text_len = strlen(text), suffix_len = strlen(suffix);
    return text_len >= suffix_len && strcmp(text + text_len - suffix_len, suffix) == 0;
}

/* Same text as `stack_trace` in crates/lynx_ir/src/interp.rs: the exception constructors
 * and `__raise` creating the trace are left out. */
lynx_str lynx_stack_trace(void) {
    int32_t top = lynx_trace_depth < LYNX_TRACE_MAX ? lynx_trace_depth : LYNX_TRACE_MAX;
    while (top > 0 && (lynx_ends_with(lynx_trace[top - 1], ".new") ||
                       strcmp(lynx_trace[top - 1], "__raise") == 0)) {
        top--;
    }
    lynx_str text = lynx_str_lit("", 0);
    for (int32_t i = top - 1; i >= 0; i--) {
        text = lynx_str_concat(text, lynx_str_lit("\n    at ", 8));
        text = lynx_str_concat(text, lynx_str_lit(lynx_trace[i], (int64_t)strlen(lynx_trace[i])));
    }
    return text;
}

lynx_str lynx_type_name(void *object) { return ((const lynx_object *)object)->klass->name; }

lynx_str lynx_object_to_string(void *object) {
    const lynx_object *header = (const lynx_object *)object;
    char hash[16];
    int len = snprintf(hash, sizeof hash, "@%" PRIx32, (uint32_t)lynx_identity_hash(object));
    return lynx_str_concat(header->klass->name, lynx_str_lit(hash, len));
}

void lynx_print(lynx_str text) {
    if (text.len > 0) fwrite(text.data, 1, (size_t)text.len, stdout);
}

void lynx_println(lynx_str text) {
    lynx_print(text);
    fputc('\n', stdout);
}

void lynx_println_empty(void) { fputc('\n', stdout); }

void lynx_eprintln(lynx_str text) {
    /* Standard output first, so the two streams appear in order. */
    fflush(stdout);
    fwrite(text.data, 1, (size_t)text.len, stderr);
    fputc('\n', stderr);
    fflush(stderr);
}


/* Platform layer (Architecture 2.3).
 * Runtime functions that standard-library modules declare `native`. They report errors
 * through lynx_status(); the interpreter mirrors them in crates/lynx_ir/src/natives.rs. */


static void status_ok(void) {
    status_code = LYNX_STATUS_OK;
    status_text = lynx_str_lit("", 0);
}

/* The status for an errno value from the C library. */
static void status_errno(int error) {
    switch (error) {
    case ENOENT:
    case ENOTDIR: status_code = LYNX_STATUS_NOT_FOUND; break;
    case EACCES:
    case EPERM: status_code = LYNX_STATUS_PERMISSION; break;
    case EEXIST: status_code = LYNX_STATUS_EXISTS; break;
    default: status_code = LYNX_STATUS_OTHER; break;
    }
    const char *message = strerror(error);
    status_text = lynx_str_copy(message, strlen(message));
}

int32_t lynx_status(void) { return status_code; }
lynx_str lynx_status_message(void) { return status_text; }

lynx_str lynx_str_join(lynx_array *parts, lynx_str separator) {
    const lynx_str *items = (const lynx_str *)LYNX_ARRAY_DATA(parts);
    int64_t total = 0;
    for (int32_t i = 0; i < parts->length; i++) total += items[i].len;
    if (parts->length > 1) total += separator.len * (parts->length - 1);
    char *memory = lynx_alloc((size_t)total);
    int64_t at = 0;
    for (int32_t i = 0; i < parts->length; i++) {
        if (i > 0 && separator.len > 0) {
            memcpy(memory + at, separator.data, (size_t)separator.len);
            at += separator.len;
        }
        if (items[i].len > 0) memcpy(memory + at, items[i].data, (size_t)items[i].len);
        at += items[i].len;
    }
    return lynx_str_lit(memory, total);
}

/* A NUL-terminated copy, for C library calls. The caller frees it. */
static char *c_string(lynx_str s) {
    char *copy = malloc((size_t)s.len + 1);
    if (copy == NULL) lynx_out_of_memory();
    memcpy(copy, s.data, (size_t)s.len);
    copy[s.len] = '\0';
    return copy;
}

int64_t lynx_parse_long(lynx_str text) {
    int64_t i = 0;
    bool negative = false;
    if (i < text.len && (text.data[i] == '+' || text.data[i] == '-')) {
        negative = text.data[i] == '-';
        i++;
    }
    if (i == text.len) {
        status_code = LYNX_STATUS_INVALID_FORMAT;
        return 0;
    }
    /* Accumulated as a negative number, which reaches INT64_MIN. */
    int64_t value = 0;
    for (; i < text.len; i++) {
        char c = text.data[i];
        if (c < '0' || c > '9' || value < (INT64_MIN + (c - '0')) / 10) {
            status_code = LYNX_STATUS_INVALID_FORMAT;
            return 0;
        }
        value = value * 10 - (c - '0');
    }
    if (!negative) {
        if (value == INT64_MIN) {
            status_code = LYNX_STATUS_INVALID_FORMAT;
            return 0;
        }
        value = -value;
    }
    status_ok();
    return value;
}

/* [+-](digits[.digits] | .digits)[(e|E)[+-]digits], as the interpreter accepts it. */
static bool valid_double(lynx_str s) {
    int64_t i = 0, digits = 0;
    if (i < s.len && (s.data[i] == '+' || s.data[i] == '-')) i++;
    while (i < s.len && s.data[i] >= '0' && s.data[i] <= '9') { i++; digits++; }
    if (i < s.len && s.data[i] == '.') {
        i++;
        while (i < s.len && s.data[i] >= '0' && s.data[i] <= '9') { i++; digits++; }
    }
    if (digits == 0) return false;
    if (i < s.len && (s.data[i] == 'e' || s.data[i] == 'E')) {
        i++;
        if (i < s.len && (s.data[i] == '+' || s.data[i] == '-')) i++;
        int64_t exponent = i;
        while (i < s.len && s.data[i] >= '0' && s.data[i] <= '9') i++;
        if (i == exponent) return false;
    }
    return i == s.len;
}

double lynx_parse_double(lynx_str text) {
    if (!valid_double(text)) {
        status_code = LYNX_STATUS_INVALID_FORMAT;
        return 0.0;
    }
    char *copy = c_string(text);
    double value = strtod(copy, NULL);
    free(copy);
    status_ok();
    return value;
}

lynx_str lynx_format_fixed(double value, int32_t decimals) {
    if (value != value) return lynx_str_lit("NaN", 3);
    if (value > 1.7976931348623157e308) return lynx_str_lit("Infinity", 8);
    if (value < -1.7976931348623157e308) return lynx_str_lit("-Infinity", 9);
    if (decimals < 0) decimals = 0;
    if (decimals > 20) decimals = 20;
    int len = snprintf(NULL, 0, "%.*f", (int)decimals, value);
    char *memory = lynx_alloc((size_t)len + 1);
    snprintf(memory, (size_t)len + 1, "%.*f", (int)decimals, value);
    return lynx_str_lit(memory, len);
}

double lynx_math_sqrt(double x) { return sqrt(x); }
double lynx_math_sin(double x) { return sin(x); }
double lynx_math_cos(double x) { return cos(x); }
double lynx_math_tan(double x) { return tan(x); }
double lynx_math_asin(double x) { return asin(x); }
double lynx_math_acos(double x) { return acos(x); }
double lynx_math_atan(double x) { return atan(x); }
double lynx_math_atan2(double y, double x) { return atan2(y, x); }
double lynx_math_exp(double x) { return exp(x); }
double lynx_math_log(double x) { return log(x); }
double lynx_math_log10(double x) { return log10(x); }
double lynx_math_pow(double x, double y) { return pow(x, y); }
double lynx_math_floor(double x) { return floor(x); }
double lynx_math_ceil(double x) { return ceil(x); }
double lynx_math_round(double x) { return round(x); }

/* Environment variables (lynx:system). An unset variable gives "" and the status
 * LYNX_STATUS_NOT_FOUND. */
lynx_str lynx_env_get(lynx_str name) {
#if defined(_WIN32)
    int count = MultiByteToWideChar(CP_UTF8, 0, name.data, (int)name.len, NULL, 0);
    wchar_t *wide = malloc(((size_t)count + 1) * sizeof(wchar_t));
    if (wide == NULL) lynx_out_of_memory();
    MultiByteToWideChar(CP_UTF8, 0, name.data, (int)name.len, wide, count);
    wide[count] = L'\0';
    const wchar_t *value = _wgetenv(wide);
    free(wide);
    if (value == NULL) {
        status_code = LYNX_STATUS_NOT_FOUND;
        status_text = lynx_str_lit("", 0);
        return lynx_str_lit("", 0);
    }
    int utf8_len = WideCharToMultiByte(CP_UTF8, 0, value, -1, NULL, 0, NULL, NULL) - 1;
    char *utf8 = lynx_alloc((size_t)utf8_len + 1);
    WideCharToMultiByte(CP_UTF8, 0, value, -1, utf8, utf8_len + 1, NULL, NULL);
    status_ok();
    return lynx_str_lit(utf8, utf8_len);
#else
    char *c = c_string(name);
    const char *value = getenv(c);
    free(c);
    if (value == NULL) {
        status_code = LYNX_STATUS_NOT_FOUND;
        status_text = lynx_str_lit("", 0);
        return lynx_str_lit("", 0);
    }
    status_ok();
    return lynx_str_copy(value, strlen(value));
#endif
}

/* Files. */

#if defined(_WIN32)
/* Paths are UTF-8 in Lynx and UTF-16 in Windows. The caller frees the result. */
static wchar_t *wide_path(lynx_str path) {
    int count = MultiByteToWideChar(CP_UTF8, 0, path.data, (int)path.len, NULL, 0);
    wchar_t *wide = malloc(((size_t)count + 1) * sizeof(wchar_t));
    if (wide == NULL) lynx_out_of_memory();
    MultiByteToWideChar(CP_UTF8, 0, path.data, (int)path.len, wide, count);
    wide[count] = L'\0';
    return wide;
}

static FILE *open_file(lynx_str path, const wchar_t *mode) {
    wchar_t *wide = wide_path(path);
    FILE *file = _wfopen(wide, mode);
    free(wide);
    return file;
}

typedef struct _stat64 file_info;

static int path_info(lynx_str path, file_info *info) {
    wchar_t *wide = wide_path(path);
    int result = _wstat64(wide, info);
    free(wide);
    return result;
}
#define IS_DIRECTORY(info) (((info).st_mode & _S_IFDIR) != 0)
#else
static FILE *open_file(lynx_str path, const char *mode) {
    char *c = c_string(path);
    FILE *file = fopen(c, mode);
    free(c);
    return file;
}

typedef struct stat file_info;

static int path_info(lynx_str path, file_info *info) {
    char *c = c_string(path);
    int result = stat(c, info);
    free(c);
    return result;
}
#define IS_DIRECTORY(info) S_ISDIR((info).st_mode)
#endif

#if defined(_WIN32)
#define MODE(text) L##text
#else
#define MODE(text) text
#endif

/* Reads the rest of a file into a new string. */
static lynx_str read_all(FILE *file) {
    size_t capacity = 4096, len = 0;
    char *buffer = malloc(capacity);
    if (buffer == NULL) lynx_out_of_memory();
    size_t got;
    while ((got = fread(buffer + len, 1, capacity - len, file)) > 0) {
        len += got;
        if (len == capacity) {
            capacity *= 2;
            char *grown = realloc(buffer, capacity);
            if (grown == NULL) lynx_out_of_memory();
            buffer = grown;
        }
    }
    lynx_str result = lynx_str_copy(buffer, len);
    free(buffer);
    return result;
}

/* A ubyte[] with a copy of the bytes. */
static lynx_array *new_bytes(const char *data, size_t length) {
    if (length > INT32_MAX) lynx_fatal("Fatal error: more than 2147483647 bytes in one array");
    lynx_array *array = lynx_new_array_of((int32_t)length, 1, NULL);
    if (length > 0) memcpy(LYNX_ARRAY_DATA(array), data, length);
    return array;
}

static lynx_str bytes_as_str(const lynx_array *bytes) {
    return lynx_str_lit((const char *)LYNX_ARRAY_DATA(bytes), bytes->length);
}

lynx_array *lynx_bytes_from_text(lynx_str text) { return new_bytes(text.data, (size_t)text.len); }

/* Whether bytes are UTF-8: no stray or missing continuation bytes, longer forms than needed,
 * surrogates, or characters above U+10FFFF. */
static bool is_utf8(const uint8_t *at, size_t length) {
    const uint8_t *end = at + length;
    while (at < end) {
        uint8_t first = *at++;
        if (first < 0x80) continue;
        int more = first >= 0xF0 ? 3 : first >= 0xE0 ? 2 : 1;
        if (first < 0xC2 || first > 0xF4 || end - at < more) return false;
        uint8_t low = first == 0xE0 ? 0xA0 : first == 0xF0 ? 0x90 : 0x80;
        uint8_t high = first == 0xED ? 0x9F : first == 0xF4 ? 0x8F : 0xBF;
        if (at[0] < low || at[0] > high) return false;
        for (int i = 1; i < more; i++) {
            if ((at[i] & 0xC0) != 0x80) return false;
        }
        at += more;
    }
    return true;
}

lynx_str lynx_bytes_to_text(lynx_array *bytes, int32_t start, int32_t count) {
    const char *data = (const char *)LYNX_ARRAY_DATA(bytes) + start;
    if (!is_utf8((const uint8_t *)data, (size_t)count)) {
        status_code = LYNX_STATUS_INVALID_FORMAT;
        return lynx_str_lit("", 0);
    }
    status_ok();
    /* A copy: the array may change. */
    return lynx_str_copy(data, (size_t)count);
}

int32_t lynx_float_bits(float value) {
    int32_t bits;
    memcpy(&bits, &value, sizeof bits);
    return bits;
}

float lynx_float_from_bits(int32_t bits) {
    float value;
    memcpy(&value, &bits, sizeof value);
    return value;
}

int64_t lynx_double_bits(double value) {
    int64_t bits;
    memcpy(&bits, &value, sizeof bits);
    return bits;
}

double lynx_double_from_bits(int64_t bits) {
    double value;
    memcpy(&value, &bits, sizeof value);
    return value;
}

lynx_array *lynx_fs_read_bytes(lynx_str path) {
    lynx_str content = lynx_fs_read(path);
    return new_bytes(content.data, (size_t)content.len);
}

void lynx_fs_write_bytes(lynx_str path, lynx_array *bytes, bool append) {
    lynx_fs_write(path, bytes_as_str(bytes), append);
}

lynx_str lynx_fs_read(lynx_str path) {
    FILE *file = open_file(path, MODE("rb"));
    if (file == NULL) {
        status_errno(errno);
        return lynx_str_lit("", 0);
    }
    lynx_str text = read_all(file);
    fclose(file);
    status_ok();
    return text;
}

void lynx_fs_write(lynx_str path, lynx_str text, bool append) {
    FILE *file = open_file(path, append ? MODE("ab") : MODE("wb"));
    if (file == NULL) {
        status_errno(errno);
        return;
    }
    size_t written = text.len > 0 ? fwrite(text.data, 1, (size_t)text.len, file) : 0;
    int error = errno;
    if (fclose(file) != 0 || written != (size_t)text.len) {
        status_errno(error);
        return;
    }
    status_ok();
}

bool lynx_fs_exists(lynx_str path) {
    file_info info;
    status_ok();
    return path_info(path, &info) == 0;
}

bool lynx_fs_is_directory(lynx_str path) {
    file_info info;
    status_ok();
    return path_info(path, &info) == 0 && IS_DIRECTORY(info);
}

int64_t lynx_fs_size(lynx_str path) {
    file_info info;
    if (path_info(path, &info) != 0) {
        status_errno(errno);
        return 0;
    }
    status_ok();
    return (int64_t)info.st_size;
}

void lynx_fs_create_directory(lynx_str path) {
#if defined(_WIN32)
    wchar_t *wide = wide_path(path);
    int result = _wmkdir(wide);
    free(wide);
#else
    char *c = c_string(path);
    int result = mkdir(c, 0777);
    free(c);
#endif
    if (result != 0) {
        status_errno(errno);
        return;
    }
    status_ok();
}

void lynx_fs_delete(lynx_str path) {
    file_info info;
    if (path_info(path, &info) != 0) {
        status_errno(errno);
        return;
    }
#if defined(_WIN32)
    wchar_t *wide = wide_path(path);
    int result = IS_DIRECTORY(info) ? _wrmdir(wide) : _wremove(wide);
    free(wide);
#else
    char *c = c_string(path);
    int result = IS_DIRECTORY(info) ? rmdir(c) : unlink(c);
    free(c);
#endif
    if (result != 0) {
        status_errno(errno);
        return;
    }
    status_ok();
}

static int compare_names(const void *a, const void *b) {
    return lynx_str_compare(*(const lynx_str *)a, *(const lynx_str *)b);
}

/* Room for more names. The buffer is collector memory, so it keeps the names alive. */
static lynx_str *grow_names(lynx_str *names, size_t count, size_t *capacity) {
    if (count < *capacity) return names;
    *capacity *= 2;
    lynx_str *grown = (lynx_str *)lynx_alloc_object(*capacity * sizeof(lynx_str));
    if (count > 0) memcpy(grown, names, count * sizeof(lynx_str));
    return grown;
}

lynx_array *lynx_fs_list(lynx_str path) {
    size_t count = 0, capacity = 16;
    lynx_str *names = (lynx_str *)lynx_alloc_object(capacity * sizeof(lynx_str));
#if defined(_WIN32)
    lynx_str pattern = lynx_str_concat(path, lynx_str_lit("\\*", 2));
    wchar_t *wide = wide_path(pattern);
    WIN32_FIND_DATAW entry;
    HANDLE find = FindFirstFileW(wide, &entry);
    free(wide);
    if (find == INVALID_HANDLE_VALUE) {
        DWORD error = GetLastError();
        status_errno(error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND ? ENOENT
                     : error == ERROR_ACCESS_DENIED                               ? EACCES
                                                                                  : EIO);
        return lynx_new_array(0, sizeof(lynx_str));
    }
    do {
        if (wcscmp(entry.cFileName, L".") == 0 || wcscmp(entry.cFileName, L"..") == 0) continue;
        int len = WideCharToMultiByte(CP_UTF8, 0, entry.cFileName, -1, NULL, 0, NULL, NULL) - 1;
        char *utf8 = lynx_alloc((size_t)len + 1);
        WideCharToMultiByte(CP_UTF8, 0, entry.cFileName, -1, utf8, len + 1, NULL, NULL);
        names = grow_names(names, count, &capacity);
        names[count++] = lynx_str_lit(utf8, len);
    } while (FindNextFileW(find, &entry));
    FindClose(find);
#else
    char *c = c_string(path);
    DIR *dir = opendir(c);
    free(c);
    if (dir == NULL) {
        status_errno(errno);
        return lynx_new_array(0, sizeof(lynx_str));
    }
    struct dirent *entry;
    while ((entry = readdir(dir)) != NULL) {
        if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) continue;
        names = grow_names(names, count, &capacity);
        names[count++] = lynx_str_copy(entry->d_name, strlen(entry->d_name));
    }
    closedir(dir);
#endif
    qsort(names, count, sizeof(lynx_str), compare_names);
    lynx_array *array = lynx_new_array((int32_t)count, sizeof(lynx_str));
    if (count > 0) memcpy(LYNX_ARRAY_DATA(array), names, count * sizeof(lynx_str));
    status_ok();
    return array;
}

lynx_str lynx_fs_temp_directory(void) {
    static uint32_t counter = 0;
#if defined(_WIN32)
    wchar_t base[MAX_PATH + 1];
    DWORD len = GetTempPathW(MAX_PATH + 1, base);
    if (len == 0) {
        status_errno(EIO);
        return lynx_str_lit("", 0);
    }
    int utf8_len = WideCharToMultiByte(CP_UTF8, 0, base, (int)len, NULL, 0, NULL, NULL);
    char *utf8 = lynx_alloc((size_t)utf8_len);
    WideCharToMultiByte(CP_UTF8, 0, base, (int)len, utf8, utf8_len, NULL, NULL);
    lynx_str prefix = lynx_str_lit(utf8, utf8_len);
    unsigned long process = (unsigned long)GetCurrentProcessId();
#else
    const char *tmp = getenv("TMPDIR");
    if (tmp == NULL || tmp[0] == '\0') tmp = "/tmp";
    lynx_str prefix = lynx_str_concat(lynx_str_copy(tmp, strlen(tmp)), lynx_str_lit("/", 1));
    unsigned long process = (unsigned long)getpid();
#endif
    for (int attempt = 0; attempt < 1000; attempt++) {
        char name[64];
        int name_len = snprintf(name, sizeof name, "lynx-%lu-%" PRIu32 "-%d", process, ++counter,
                                (int)(clock() & 0xffff));
        lynx_str dir = lynx_str_concat(prefix, lynx_str_copy(name, (size_t)name_len));
        lynx_fs_create_directory(dir);
        if (status_code == LYNX_STATUS_OK) return dir;
        if (status_code != LYNX_STATUS_EXISTS) return lynx_str_lit("", 0);
    }
    return lynx_str_lit("", 0);
}

/* Running programs (lynx:process). The child shares standard input, output, and error;
 * the result is its exit code, or -1 with a status when it cannot be started. */

#if defined(_WIN32)
/* Appends `arg` to a command line, quoted the way the Microsoft C runtime splits it:
 * backslashes are literal except before a quote, where they are doubled. */
static size_t append_argument(char *out, size_t at, lynx_str arg) {
    bool plain = arg.len > 0;
    for (int64_t i = 0; i < arg.len && plain; i++) {
        char c = arg.data[i];
        plain = c != ' ' && c != '\t' && c != '\n' && c != '\v' && c != '"';
    }
    if (plain) {
        memcpy(out + at, arg.data, (size_t)arg.len);
        return at + (size_t)arg.len;
    }
    out[at++] = '"';
    size_t backslashes = 0;
    for (int64_t i = 0; i < arg.len; i++) {
        char c = arg.data[i];
        if (c == '\\') {
            backslashes++;
            continue;
        }
        size_t repeat = c == '"' ? backslashes * 2 + 1 : backslashes;
        for (size_t k = 0; k < repeat; k++) out[at++] = '\\';
        backslashes = 0;
        out[at++] = c;
    }
    for (size_t k = 0; k < backslashes * 2; k++) out[at++] = '\\';
    out[at++] = '"';
    return at;
}

/* A standard handle the child can inherit, or NULL. The caller closes it. */
static HANDLE inheritable(DWORD which) {
    HANDLE handle = GetStdHandle(which);
    HANDLE copy = NULL;
    if (handle == NULL || handle == INVALID_HANDLE_VALUE) return NULL;
    if (!DuplicateHandle(GetCurrentProcess(), handle, GetCurrentProcess(), &copy, 0, TRUE,
                         DUPLICATE_SAME_ACCESS)) {
        return NULL;
    }
    return copy;
}
#else
extern char **environ;
#endif

int32_t lynx_process_run(lynx_str program, lynx_array *arguments) {
    const lynx_str *args = (const lynx_str *)LYNX_ARRAY_DATA(arguments);
    int32_t count = arguments->length;
    /* What the program printed comes before what the child prints. */
    fflush(stdout);
    fflush(stderr);
#if defined(_WIN32)
    /* Each byte can become two, plus quotes and a space per argument. */
    size_t size = (size_t)program.len * 2 + 3;
    for (int32_t i = 0; i < count; i++) size += (size_t)args[i].len * 2 + 3;
    char *line = malloc(size + 1);
    if (line == NULL) lynx_out_of_memory();
    size_t len = append_argument(line, 0, program);
    for (int32_t i = 0; i < count; i++) {
        line[len++] = ' ';
        len = append_argument(line, len, args[i]);
    }
    wchar_t *wide = wide_path(lynx_str_lit(line, (int64_t)len));
    free(line);
    STARTUPINFOW startup;
    memset(&startup, 0, sizeof startup);
    startup.cb = sizeof startup;
    startup.dwFlags = STARTF_USESTDHANDLES;
    startup.hStdInput = inheritable(STD_INPUT_HANDLE);
    startup.hStdOutput = inheritable(STD_OUTPUT_HANDLE);
    startup.hStdError = inheritable(STD_ERROR_HANDLE);
    PROCESS_INFORMATION child;
    BOOL started = CreateProcessW(NULL, wide, NULL, NULL, TRUE, 0, NULL, NULL, &startup, &child);
    DWORD error = started ? 0 : GetLastError();
    free(wide);
    HANDLE handles[3] = {startup.hStdInput, startup.hStdOutput, startup.hStdError};
    for (int i = 0; i < 3; i++) {
        if (handles[i] != NULL) CloseHandle(handles[i]);
    }
    if (!started) {
        status_errno(error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND ? ENOENT
                     : error == ERROR_ACCESS_DENIED                               ? EACCES
                                                                                  : EIO);
        return -1;
    }
    WaitForSingleObject(child.hProcess, INFINITE);
    DWORD code = 0;
    GetExitCodeProcess(child.hProcess, &code);
    CloseHandle(child.hProcess);
    CloseHandle(child.hThread);
    status_ok();
    return (int32_t)code;
#else
    char **argv = malloc(((size_t)count + 2) * sizeof(char *));
    if (argv == NULL) lynx_out_of_memory();
    argv[0] = c_string(program);
    for (int32_t i = 0; i < count; i++) argv[i + 1] = c_string(args[i]);
    argv[count + 1] = NULL;
    pid_t child;
    int error = posix_spawnp(&child, argv[0], NULL, NULL, argv, environ);
    for (int32_t i = 0; i <= count; i++) free(argv[i]);
    free(argv);
    if (error != 0) {
        status_errno(error);
        return -1;
    }
    int result;
    while (waitpid(child, &result, 0) == -1) {
        if (errno != EINTR) {
            status_errno(errno);
            return -1;
        }
    }
    status_ok();
    if (WIFEXITED(result)) return WEXITSTATUS(result);
    /* Killed by a signal: the shell's convention. */
    if (WIFSIGNALED(result)) return 128 + WTERMSIG(result);
    return -1;
#endif
}

/* Open files: a handle is the index plus one. Reading and writing files are separate. */
static FILE **files = NULL;
static int32_t file_count = 0;

int32_t lynx_fs_open(lynx_str path, int32_t mode) {
    FILE *file = open_file(path, mode == 0 ? MODE("rb") : mode == 2 ? MODE("ab") : MODE("wb"));
    if (file == NULL) {
        status_errno(errno);
        return 0;
    }
    LYNX_LOCK();
    FILE **grown = realloc(files, ((size_t)file_count + 1) * sizeof(FILE *));
    if (grown == NULL) lynx_out_of_memory();
    files = grown;
    files[file_count++] = file;
    int32_t handle = file_count;
    LYNX_UNLOCK();
    status_ok();
    return handle;
}

static FILE *file_of(int32_t handle) {
    LYNX_LOCK();
    FILE *file = handle >= 1 && handle <= file_count ? files[handle - 1] : NULL;
    LYNX_UNLOCK();
    if (file == NULL) {
        status_code = LYNX_STATUS_OTHER;
        status_text = lynx_str_lit("the file is closed", 18);
    }
    return file;
}

lynx_str lynx_fs_read_line(int32_t handle) {
    FILE *file = file_of(handle);
    if (file == NULL) return lynx_str_lit("", 0);
    size_t capacity = 128, len = 0;
    char *buffer = malloc(capacity);
    if (buffer == NULL) lynx_out_of_memory();
    int c;
    bool any = false;
    while ((c = fgetc(file)) != EOF) {
        any = true;
        if (c == '\n') break;
        if (len == capacity) {
            capacity *= 2;
            char *grown = realloc(buffer, capacity);
            if (grown == NULL) lynx_out_of_memory();
            buffer = grown;
        }
        buffer[len++] = (char)c;
    }
    if (!any) {
        free(buffer);
        status_code = LYNX_STATUS_END_OF_FILE;
        return lynx_str_lit("", 0);
    }
    if (c == '\n' && len > 0 && buffer[len - 1] == '\r') len--;
    lynx_str line = lynx_str_copy(buffer, len);
    free(buffer);
    status_ok();
    return line;
}

lynx_str lynx_fs_read_rest(int32_t handle) {
    FILE *file = file_of(handle);
    if (file == NULL) return lynx_str_lit("", 0);
    lynx_str text = read_all(file);
    status_ok();
    return text;
}

void lynx_fs_write_handle(int32_t handle, lynx_str text) {
    FILE *file = file_of(handle);
    if (file == NULL) return;
    if (text.len > 0 && fwrite(text.data, 1, (size_t)text.len, file) != (size_t)text.len) {
        status_errno(errno);
        return;
    }
    status_ok();
}

/* Time (the event loop's timers). */

#if !defined(_WIN32)
#include <time.h>
#endif

int64_t lynx_time_ms(void) {
#if defined(_WIN32)
    return (int64_t)GetTickCount64();
#else
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
#endif
}

void lynx_sleep_ms(int64_t milliseconds) {
    if (milliseconds <= 0) return;
#if defined(_WIN32)
    Sleep((DWORD)milliseconds);
#else
    struct timespec wait;
    wait.tv_sec = (time_t)(milliseconds / 1000);
    wait.tv_nsec = (long)(milliseconds % 1000) * 1000000;
    while (nanosleep(&wait, &wait) != 0 && errno == EINTR) {
    }
#endif
}

void lynx_fs_close(int32_t handle) {
    FILE *file = file_of(handle);
    if (file != NULL) {
        fclose(file);
        LYNX_LOCK();
        files[handle - 1] = NULL;
        LYNX_UNLOCK();
    }
    status_ok();
}

/* Threads, mutexes, and atomics (lynx:threading, Specification 21.3). */

/* lynx:core's event loop for the running thread. */
void *lynx_thread_loop(void) { return lynx_this_thread()->loop; }
void lynx_thread_set_loop(void *loop) { lynx_this_thread()->loop = loop; }

typedef struct lynx_thread_handle {
#if defined(_WIN32)
    HANDLE handle;
#else
    pthread_t handle;
#endif
    /* The lynx:threading `Thread` it runs. */
    void *thread;
    bool joined;
    /* The running threads, a list the collector sees (from `lynx_running`), so a thread's
     * object stays alive until the thread has registered and holds it on its stack. */
    struct lynx_thread_handle *next;
} lynx_thread_handle;

static lynx_thread_handle *lynx_running = NULL;

static void lynx_thread_body(lynx_thread_handle *handle) {
#if defined(LYNX_GC)
    gc_register_thread(&handle);
#else
    struct GC_stack_base base;
    GC_get_stack_base(&base);
    GC_register_my_thread(&base);
#endif
    lynx_run_thread(handle->thread);
    LYNX_LOCK();
    for (lynx_thread_handle **link = &lynx_running; *link != NULL; link = &(*link)->next) {
        if (*link == handle) {
            *link = handle->next;
            break;
        }
    }
    LYNX_UNLOCK();
    lynx_thread_state *state = lynx_state;
    lynx_state = NULL;
#if defined(LYNX_GC)
    gc_thread_state(NULL, 0);
    free(state);
    gc_unregister_thread();
#else
    if (state != NULL) GC_FREE(state);
    GC_unregister_my_thread();
#endif
}

#if defined(_WIN32)
static DWORD WINAPI lynx_thread_entry(LPVOID handle) {
    lynx_thread_body((lynx_thread_handle *)handle);
    return 0;
}
#else
static void *lynx_thread_entry(void *handle) {
    lynx_thread_body((lynx_thread_handle *)handle);
    return NULL;
}
#endif

void *lynx_thread_start(void *thread) {
    lynx_thread_handle *handle = (lynx_thread_handle *)lynx_alloc_object(sizeof(lynx_thread_handle));
    handle->thread = thread;
    LYNX_LOCK();
    handle->next = lynx_running;
    lynx_running = handle;
    LYNX_UNLOCK();
#if defined(_WIN32)
    handle->handle = CreateThread(NULL, 0, lynx_thread_entry, handle, 0, NULL);
    bool started = handle->handle != NULL;
#else
    bool started = pthread_create(&handle->handle, NULL, lynx_thread_entry, handle) == 0;
#endif
    if (!started) {
        LYNX_LOCK();
        lynx_running = handle->next;
        LYNX_UNLOCK();
        status_code = LYNX_STATUS_OTHER;
        status_text = lynx_str_lit("cannot start a thread", 21);
        return NULL;
    }
    status_ok();
    return handle;
}

void lynx_thread_join(void *handle_object) {
    lynx_thread_handle *handle = (lynx_thread_handle *)handle_object;
    if (handle == NULL || handle->joined) return;
#if defined(_WIN32)
    WaitForSingleObject(handle->handle, INFINITE);
    CloseHandle(handle->handle);
#else
    pthread_join(handle->handle, NULL);
#endif
    handle->joined = true;
}

/* Mutexes are not reentrant: a thread that locks one it holds waits forever. */
void *lynx_mutex_new(void) {
#if defined(_WIN32)
    SRWLOCK *mutex = (SRWLOCK *)lynx_alloc_atomic(sizeof(SRWLOCK));
    if (mutex == NULL) lynx_out_of_memory();
    InitializeSRWLock(mutex);
#else
    pthread_mutex_t *mutex = (pthread_mutex_t *)lynx_alloc_atomic(sizeof(pthread_mutex_t));
    if (mutex == NULL) lynx_out_of_memory();
    pthread_mutex_init(mutex, NULL);
#endif
    return mutex;
}

void lynx_mutex_lock(void *mutex) {
#if defined(_WIN32)
    AcquireSRWLockExclusive((SRWLOCK *)mutex);
#else
    pthread_mutex_lock((pthread_mutex_t *)mutex);
#endif
}

void lynx_mutex_unlock(void *mutex) {
#if defined(_WIN32)
    ReleaseSRWLockExclusive((SRWLOCK *)mutex);
#else
    pthread_mutex_unlock((pthread_mutex_t *)mutex);
#endif
}

bool lynx_mutex_try_lock(void *mutex) {
#if defined(_WIN32)
    return TryAcquireSRWLockExclusive((SRWLOCK *)mutex) != 0;
#else
    return pthread_mutex_trylock((pthread_mutex_t *)mutex) == 0;
#endif
}

/* An atomic cell: one 64-bit integer, read and changed with sequentially consistent
 * operations. */
void *lynx_atomic_new(int64_t value) {
    int64_t *cell = (int64_t *)lynx_alloc_atomic(sizeof(int64_t));
    *cell = value;
    return cell;
}

int64_t lynx_atomic_get(void *cell) {
#if defined(_WIN32)
    return InterlockedOr64((volatile LONG64 *)cell, 0);
#else
    return __atomic_load_n((int64_t *)cell, __ATOMIC_SEQ_CST);
#endif
}

void lynx_atomic_set(void *cell, int64_t value) {
#if defined(_WIN32)
    InterlockedExchange64((volatile LONG64 *)cell, value);
#else
    __atomic_store_n((int64_t *)cell, value, __ATOMIC_SEQ_CST);
#endif
}

/* Adds `delta`, wrapping; returns the new value. */
int64_t lynx_atomic_add(void *cell, int64_t delta) {
#if defined(_WIN32)
    return (int64_t)((uint64_t)InterlockedExchangeAdd64((volatile LONG64 *)cell, delta) + (uint64_t)delta);
#else
    return __atomic_add_fetch((int64_t *)cell, delta, __ATOMIC_SEQ_CST);
#endif
}

bool lynx_atomic_compare_set(void *cell, int64_t expected, int64_t value) {
#if defined(_WIN32)
    return InterlockedCompareExchange64((volatile LONG64 *)cell, value, expected) == expected;
#else
    return __atomic_compare_exchange_n((int64_t *)cell, &expected, value, false, __ATOMIC_SEQ_CST,
                                       __ATOMIC_SEQ_CST);
#endif
}


/* Sockets (lynx:networking, Specification 21.4).
 * Operations are started, then finish: `lynx_net_poll` waits for the next one to finish on
 * the running thread. Windows completes them through an I/O completion port; macOS and
 * Linux try them when kqueue or epoll reports the socket ready. An operation's id is its
 * address until `lynx_net_finish` frees it; a socket belongs to the thread that made it. */

enum { LYNX_IO_ACCEPT, LYNX_IO_CONNECT, LYNX_IO_RECEIVE, LYNX_IO_SEND };

#if defined(_WIN32)
typedef SOCKET lynx_socket;
#else
typedef int lynx_socket;
#endif

typedef struct lynx_io_op {
#if defined(_WIN32)
    OVERLAPPED overlapped; /* first, so the completion leads back to the operation */
    WSABUF wsabuf;
    SOCKET accepted;
    char addresses[2 * (sizeof(SOCKADDR_STORAGE) + 16)];
#endif
    int kind;
    lynx_socket socket;
    /* Received bytes, or a copy of the bytes to send. */
    char *buffer;
    size_t length;
    size_t done;
    int64_t result;
    bool finished;
    int32_t status;
    char message[160];
    struct lynx_io_op *next;
} lynx_io_op;

typedef struct lynx_io {
#if defined(_WIN32)
    HANDLE port;
#else
    int poller;
#endif
    lynx_io_op *pending;
    lynx_io_op *finished_first;
    lynx_io_op *finished_last;
} lynx_io;

static void net_error_text(lynx_io_op *op, int32_t status, const char *message) {
    op->status = status;
    snprintf(op->message, sizeof op->message, "%s", message);
}

#if defined(_WIN32)
static void net_system_error(lynx_io_op *op, DWORD error) {
    char text[140];
    DWORD n = FormatMessageA(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL, error,
                             MAKELANGID(LANG_ENGLISH, SUBLANG_ENGLISH_US), text, sizeof text, NULL);
    while (n > 0 && (text[n - 1] == '\n' || text[n - 1] == '\r' || text[n - 1] == '.')) text[--n] = 0;
    if (n == 0) snprintf(text, sizeof text, "network error %lu", (unsigned long)error);
    net_error_text(op, LYNX_STATUS_OTHER, text);
}
#define NET_LAST_ERROR() ((DWORD)WSAGetLastError())
#else
static void net_system_error(lynx_io_op *op, int error) {
    net_error_text(op, LYNX_STATUS_OTHER, strerror(error));
}
#define NET_LAST_ERROR() errno
#endif

/* The status of a platform call that did not start an operation. */
static void net_status(int32_t status, const char *message) {
    status_code = status;
    status_text = lynx_str_copy(message, strlen(message));
}

static lynx_io *net_io(void) {
    lynx_thread_state *state = lynx_this_thread();
    if (state->io == NULL) {
#if defined(_WIN32)
        static LONG started = 0;
        if (InterlockedCompareExchange(&started, 1, 0) == 0) {
            WSADATA data;
            WSAStartup(MAKEWORD(2, 2), &data);
        }
#endif
        lynx_io *io = (lynx_io *)calloc(1, sizeof(lynx_io));
        if (io == NULL) lynx_out_of_memory();
#if defined(_WIN32)
        io->port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
#elif defined(__APPLE__)
        io->poller = kqueue();
#else
        io->poller = epoll_create1(EPOLL_CLOEXEC);
#endif
        state->io = io;
    }
    return state->io;
}

static lynx_io_op *net_op(int kind, lynx_socket socket) {
    lynx_io_op *op = (lynx_io_op *)calloc(1, sizeof(lynx_io_op));
    if (op == NULL) lynx_out_of_memory();
    op->kind = kind;
    op->socket = socket;
    return op;
}

static void net_unlink(lynx_io *io, lynx_io_op *op) {
    for (lynx_io_op **link = &io->pending; *link != NULL; link = &(*link)->next) {
        if (*link == op) {
            *link = op->next;
            op->next = NULL;
            return;
        }
    }
}

/* Moves a finished operation to the queue `lynx_net_poll` hands out from. */
static void net_finish(lynx_io *io, lynx_io_op *op) {
    net_unlink(io, op);
    op->finished = true;
    op->next = NULL;
    if (io->finished_last != NULL) {
        io->finished_last->next = op;
    } else {
        io->finished_first = op;
    }
    io->finished_last = op;
}

static int64_t net_started(lynx_io *io, lynx_io_op *op) {
    op->next = io->pending;
    io->pending = op;
    status_ok();
    return (int64_t)(intptr_t)op;
}

/* The first address for host:port, or NULL with the status set. */
static struct addrinfo *net_resolve(lynx_str host, int32_t port, bool passive) {
    char name[256], service[16];
    size_t length = host.len < (int64_t)sizeof name - 1 ? (size_t)host.len : sizeof name - 1;
    memcpy(name, host.data, length);
    name[length] = 0;
    snprintf(service, sizeof service, "%d", (int)port);
    struct addrinfo hints, *found = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;
    if (passive) hints.ai_flags = AI_PASSIVE;
    if (getaddrinfo(length == 0 ? NULL : name, service, &hints, &found) != 0 || found == NULL) {
        char message[300];
        snprintf(message, sizeof message, "cannot find the address of %s", name);
        net_status(LYNX_STATUS_NOT_FOUND, message);
        return NULL;
    }
    return found;
}

static lynx_socket net_new_socket(lynx_io *io, int family) {
#if defined(_WIN32)
    SOCKET s = WSASocketW(family, SOCK_STREAM, IPPROTO_TCP, NULL, 0, WSA_FLAG_OVERLAPPED);
    if (s == INVALID_SOCKET) return s;
    CreateIoCompletionPort((HANDLE)s, io->port, 0, 0);
    return s;
#else
    (void)io;
    int s = socket(family, SOCK_STREAM, 0);
    if (s < 0) return s;
    fcntl(s, F_SETFL, fcntl(s, F_GETFL, 0) | O_NONBLOCK);
    fcntl(s, F_SETFD, FD_CLOEXEC);
#if defined(SO_NOSIGPIPE)
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
    return s;
#endif
}

#if defined(_WIN32)
#define NET_INVALID INVALID_SOCKET
#define net_close_socket closesocket
#define NET_LENGTH(n) ((int)(n))
#else
#define NET_INVALID (-1)
#define net_close_socket close
#define NET_LENGTH(n) (n)
#endif

int64_t lynx_net_listen(lynx_str host, int32_t port) {
    lynx_io *io = net_io();
    struct addrinfo *address = net_resolve(host, port, true);
    if (address == NULL) return -1;
    lynx_socket s = net_new_socket(io, address->ai_family);
    int one = 1;
    if (s == NET_INVALID ||
        setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&one, sizeof one) != 0 ||
        bind(s, address->ai_addr, NET_LENGTH(address->ai_addrlen)) != 0 || listen(s, SOMAXCONN) != 0) {
        lynx_io_op scratch;
        net_system_error(&scratch, NET_LAST_ERROR());
        net_status(scratch.status, scratch.message);
        if (s != NET_INVALID) net_close_socket(s);
        freeaddrinfo(address);
        return -1;
    }
    freeaddrinfo(address);
    status_ok();
    return (int64_t)s;
}

int32_t lynx_net_port(int64_t socket_id) {
    struct sockaddr_storage address;
    socklen_t length = sizeof address;
    if (getsockname((lynx_socket)socket_id, (struct sockaddr *)&address, &length) != 0) return 0;
    if (address.ss_family == AF_INET6) return ntohs(((struct sockaddr_in6 *)&address)->sin6_port);
    return ntohs(((struct sockaddr_in *)&address)->sin_port);
}

void lynx_net_close(int64_t socket_id) {
    lynx_io *io = net_io();
    lynx_socket s = (lynx_socket)socket_id;
#if !defined(_WIN32)
    /* Operations still waiting on the socket fail: no readiness will ever come. */
    for (lynx_io_op *op = io->pending, *next; op != NULL; op = next) {
        next = op->next;
        if (op->socket == s) {
            net_error_text(op, LYNX_STATUS_OTHER, "the socket is closed");
            net_finish(io, op);
        }
    }
#if !defined(__APPLE__)
    epoll_ctl(io->poller, EPOLL_CTL_DEL, s, NULL);
#endif
#else
    (void)io;
#endif
    net_close_socket(s);
    status_ok();
}

/* The data an operation received (valid until `lynx_net_finish`). */
lynx_str lynx_net_data(int64_t op_id) {
    lynx_io_op *op = (lynx_io_op *)(intptr_t)op_id;
    if (op->kind != LYNX_IO_RECEIVE || op->status != LYNX_STATUS_OK) return lynx_str_lit("", 0);
    return lynx_str_copy(op->buffer, (size_t)op->result);
}

lynx_array *lynx_net_data_bytes(int64_t op_id) {
    lynx_io_op *op = (lynx_io_op *)(intptr_t)op_id;
    bool received = op->kind == LYNX_IO_RECEIVE && op->status == LYNX_STATUS_OK;
    return new_bytes(op->buffer, received ? (size_t)op->result : 0);
}

/* The operation has its own copy of the bytes. */
int64_t lynx_net_send_bytes(int64_t socket_id, lynx_array *bytes) {
    return lynx_net_send(socket_id, bytes_as_str(bytes));
}

/* A finished operation's result, with its status; frees the operation. */
int64_t lynx_net_finish(int64_t op_id) {
    lynx_io_op *op = (lynx_io_op *)(intptr_t)op_id;
    int64_t result = op->result;
    if (op->status == LYNX_STATUS_OK) {
        status_ok();
    } else {
        net_status(op->status, op->message);
        result = -1;
    }
    free(op->buffer);
    free(op);
    return result;
}

#if defined(_WIN32)

static LPFN_ACCEPTEX net_accept_ex;
static LPFN_CONNECTEX net_connect_ex;

/* Loads a Winsock extension function into `function` (a pointer to the function pointer). */
static void net_extension(SOCKET s, GUID guid, void *function, DWORD size) {
    DWORD bytes = 0;
    WSAIoctl(s, SIO_GET_EXTENSION_FUNCTION_POINTER, &guid, sizeof guid, function, size, &bytes,
             NULL, NULL);
}

/* An operation that failed to start finishes at once, through the queue. */
static int64_t net_start_failed(lynx_io *io, lynx_io_op *op, DWORD error) {
    net_system_error(op, error);
    net_started(io, op);
    net_finish(io, op);
    return (int64_t)(intptr_t)op;
}

int64_t lynx_net_accept(int64_t listener) {
    lynx_io *io = net_io();
    lynx_io_op *op = net_op(LYNX_IO_ACCEPT, (SOCKET)listener);
    WSAPROTOCOL_INFOW info;
    int size = sizeof info;
    getsockopt((SOCKET)listener, SOL_SOCKET, SO_PROTOCOL_INFOW, (char *)&info, &size);
    op->accepted = net_new_socket(io, info.iAddressFamily);
    if (net_accept_ex == NULL) {
        GUID guid = WSAID_ACCEPTEX;
        net_extension(op->accepted, guid, &net_accept_ex, sizeof net_accept_ex);
    }
    DWORD bytes = 0;
    DWORD space = sizeof(SOCKADDR_STORAGE) + 16;
    if (!net_accept_ex((SOCKET)listener, op->accepted, op->addresses, 0, space, space, &bytes,
                       &op->overlapped) &&
        WSAGetLastError() != ERROR_IO_PENDING) {
        DWORD error = (DWORD)WSAGetLastError();
        closesocket(op->accepted);
        return net_start_failed(io, op, error);
    }
    return net_started(io, op);
}

int64_t lynx_net_connect(lynx_str host, int32_t port) {
    lynx_io *io = net_io();
    struct addrinfo *address = net_resolve(host, port, false);
    if (address == NULL) return -1;
    SOCKET s = net_new_socket(io, address->ai_family);
    lynx_io_op *op = net_op(LYNX_IO_CONNECT, s);
    /* ConnectEx needs a bound socket: any local address and port of the same family. */
    struct sockaddr_storage local;
    memset(&local, 0, sizeof local);
    memcpy(&local, address->ai_addr, address->ai_addrlen);
    if (address->ai_family == AF_INET6) {
        struct sockaddr_in6 *any = (struct sockaddr_in6 *)&local;
        any->sin6_port = 0;
        memset(&any->sin6_addr, 0, sizeof any->sin6_addr);
    } else {
        struct sockaddr_in *any = (struct sockaddr_in *)&local;
        any->sin_port = 0;
        any->sin_addr.s_addr = 0;
    }
    bind(s, (struct sockaddr *)&local, (int)address->ai_addrlen);
    if (net_connect_ex == NULL) {
        GUID guid = WSAID_CONNECTEX;
        net_extension(s, guid, &net_connect_ex, sizeof net_connect_ex);
    }
    BOOL started = net_connect_ex(s, address->ai_addr, (int)address->ai_addrlen, NULL, 0, NULL,
                                  &op->overlapped);
    freeaddrinfo(address);
    if (!started && WSAGetLastError() != ERROR_IO_PENDING) {
        return net_start_failed(io, op, (DWORD)WSAGetLastError());
    }
    return net_started(io, op);
}

static bool net_issue_receive(lynx_io_op *op) {
    DWORD flags = 0;
    op->wsabuf.buf = op->buffer;
    op->wsabuf.len = (ULONG)op->length;
    return WSARecv(op->socket, &op->wsabuf, 1, NULL, &flags, &op->overlapped, NULL) == 0 ||
           WSAGetLastError() == WSA_IO_PENDING;
}

static bool net_issue_send(lynx_io_op *op) {
    memset(&op->overlapped, 0, sizeof op->overlapped);
    op->wsabuf.buf = op->buffer + op->done;
    op->wsabuf.len = (ULONG)(op->length - op->done);
    return WSASend(op->socket, &op->wsabuf, 1, NULL, 0, &op->overlapped, NULL) == 0 ||
           WSAGetLastError() == WSA_IO_PENDING;
}

int64_t lynx_net_receive(int64_t socket_id, int32_t max) {
    lynx_io *io = net_io();
    lynx_io_op *op = net_op(LYNX_IO_RECEIVE, (SOCKET)socket_id);
    op->length = max > 0 ? (size_t)max : 1;
    op->buffer = (char *)malloc(op->length);
    if (op->buffer == NULL) lynx_out_of_memory();
    if (!net_issue_receive(op)) return net_start_failed(io, op, (DWORD)WSAGetLastError());
    return net_started(io, op);
}

int64_t lynx_net_send(int64_t socket_id, lynx_str data) {
    lynx_io *io = net_io();
    lynx_io_op *op = net_op(LYNX_IO_SEND, (SOCKET)socket_id);
    op->length = (size_t)data.len;
    op->buffer = (char *)malloc(op->length + 1);
    if (op->buffer == NULL) lynx_out_of_memory();
    memcpy(op->buffer, data.data, op->length);
    if (op->length == 0) {
        net_started(io, op);
        net_finish(io, op);
        return (int64_t)(intptr_t)op;
    }
    if (!net_issue_send(op)) return net_start_failed(io, op, (DWORD)WSAGetLastError());
    return net_started(io, op);
}

int64_t lynx_net_poll(int64_t timeout) {
    lynx_io *io = net_io();
    for (;;) {
        if (io->finished_first != NULL) {
            lynx_io_op *op = io->finished_first;
            io->finished_first = op->next;
            if (io->finished_first == NULL) io->finished_last = NULL;
            op->next = NULL;
            return (int64_t)(intptr_t)op;
        }
        if (io->pending == NULL) return 0;
        DWORD bytes = 0;
        ULONG_PTR key = 0;
        OVERLAPPED *overlapped = NULL;
        BOOL ok = GetQueuedCompletionStatus(io->port, &bytes, &key, &overlapped,
                                            timeout < 0 ? INFINITE : (DWORD)timeout);
        if (overlapped == NULL) return 0; /* timed out */
        lynx_io_op *op = (lynx_io_op *)overlapped;
        if (!ok) {
            net_system_error(op, GetLastError());
            if (op->kind == LYNX_IO_ACCEPT) closesocket(op->accepted);
            net_finish(io, op);
            continue;
        }
        switch (op->kind) {
        case LYNX_IO_ACCEPT: {
            SOCKET listener = op->socket;
            setsockopt(op->accepted, SOL_SOCKET, SO_UPDATE_ACCEPT_CONTEXT, (const char *)&listener,
                       sizeof listener);
            op->result = (int64_t)op->accepted;
            break;
        }
        case LYNX_IO_CONNECT:
            setsockopt(op->socket, SOL_SOCKET, SO_UPDATE_CONNECT_CONTEXT, NULL, 0);
            op->result = (int64_t)op->socket;
            break;
        case LYNX_IO_RECEIVE: op->result = (int64_t)bytes; break;
        case LYNX_IO_SEND:
            op->done += bytes;
            if (op->done < op->length) {
                if (!net_issue_send(op)) {
                    net_system_error(op, (DWORD)WSAGetLastError());
                    net_finish(io, op);
                }
                continue;
            }
            op->result = (int64_t)op->done;
            break;
        }
        net_finish(io, op);
    }
}

#else /* kqueue and epoll */

/* Tries an operation now; true when it finished (successfully or not). */
static bool net_attempt(lynx_io_op *op) {
    switch (op->kind) {
    case LYNX_IO_ACCEPT: {
        int s = accept(op->socket, NULL, NULL);
        if (s >= 0) {
            fcntl(s, F_SETFL, fcntl(s, F_GETFL, 0) | O_NONBLOCK);
            fcntl(s, F_SETFD, FD_CLOEXEC);
#if defined(SO_NOSIGPIPE)
            int one = 1;
            setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
            op->result = s;
            return true;
        }
        break;
    }
    case LYNX_IO_CONNECT: {
        int error = 0;
        socklen_t length = sizeof error;
        getsockopt(op->socket, SOL_SOCKET, SO_ERROR, &error, &length);
        if (error == EINPROGRESS || error == EALREADY) return false;
        if (error != 0) {
            net_system_error(op, error);
        } else {
            op->result = op->socket;
        }
        return true;
    }
    case LYNX_IO_RECEIVE: {
        ssize_t n = recv(op->socket, op->buffer, op->length, 0);
        if (n >= 0) {
            op->result = n;
            return true;
        }
        break;
    }
    case LYNX_IO_SEND: {
        while (op->done < op->length) {
#if defined(MSG_NOSIGNAL)
            ssize_t n = send(op->socket, op->buffer + op->done, op->length - op->done, MSG_NOSIGNAL);
#else
            ssize_t n = send(op->socket, op->buffer + op->done, op->length - op->done, 0);
#endif
            if (n < 0) break;
            op->done += (size_t)n;
        }
        if (op->done == op->length) {
            op->result = (int64_t)op->done;
            return true;
        }
        break;
    }
    }
    if (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR) return false;
    net_system_error(op, errno);
    return true;
}

static bool net_wants_write(const lynx_io_op *op) {
    return op->kind == LYNX_IO_SEND || op->kind == LYNX_IO_CONNECT;
}

/* Asks the poller to report when the operation's socket is ready for it. */
static void net_watch(lynx_io *io, lynx_socket s) {
#if defined(__APPLE__)
    for (lynx_io_op *op = io->pending; op != NULL; op = op->next) {
        if (op->socket != s) continue;
        struct kevent change;
        int16_t filter = (int16_t)(net_wants_write(op) ? EVFILT_WRITE : EVFILT_READ);
        EV_SET(&change, (uintptr_t)s, filter, (uint16_t)(EV_ADD | EV_ONESHOT), 0, 0, NULL);
        kevent(io->poller, &change, 1, NULL, 0, NULL);
    }
#else
    uint32_t events = 0;
    for (lynx_io_op *op = io->pending; op != NULL; op = op->next) {
        if (op->socket == s) events |= net_wants_write(op) ? EPOLLOUT : EPOLLIN;
    }
    struct epoll_event event;
    memset(&event, 0, sizeof event);
    event.events = events;
    event.data.fd = s;
    if (events == 0) {
        epoll_ctl(io->poller, EPOLL_CTL_DEL, s, NULL);
    } else if (epoll_ctl(io->poller, EPOLL_CTL_MOD, s, &event) != 0) {
        epoll_ctl(io->poller, EPOLL_CTL_ADD, s, &event);
    }
#endif
}

/* Starts an operation: finished at once if it can be, else watched. */
static int64_t net_begin(lynx_io *io, lynx_io_op *op) {
    net_started(io, op);
    if (net_attempt(op)) {
        net_finish(io, op);
    } else {
        net_watch(io, op->socket);
    }
    return (int64_t)(intptr_t)op;
}

int64_t lynx_net_accept(int64_t listener) {
    return net_begin(net_io(), net_op(LYNX_IO_ACCEPT, (int)listener));
}

int64_t lynx_net_connect(lynx_str host, int32_t port) {
    lynx_io *io = net_io();
    struct addrinfo *address = net_resolve(host, port, false);
    if (address == NULL) return -1;
    int s = net_new_socket(io, address->ai_family);
    lynx_io_op *op = net_op(LYNX_IO_CONNECT, s);
    int started = connect(s, address->ai_addr, address->ai_addrlen);
    int error = errno;
    freeaddrinfo(address);
    net_started(io, op);
    if (started == 0) {
        op->result = s;
        net_finish(io, op);
    } else if (error == EINPROGRESS) {
        net_watch(io, s);
    } else {
        net_system_error(op, error);
        net_finish(io, op);
    }
    return (int64_t)(intptr_t)op;
}

int64_t lynx_net_receive(int64_t socket_id, int32_t max) {
    lynx_io_op *op = net_op(LYNX_IO_RECEIVE, (int)socket_id);
    op->length = max > 0 ? (size_t)max : 1;
    op->buffer = (char *)malloc(op->length);
    if (op->buffer == NULL) lynx_out_of_memory();
    return net_begin(net_io(), op);
}

int64_t lynx_net_send(int64_t socket_id, lynx_str data) {
    lynx_io_op *op = net_op(LYNX_IO_SEND, (int)socket_id);
    op->length = (size_t)data.len;
    op->buffer = (char *)malloc(op->length + 1);
    if (op->buffer == NULL) lynx_out_of_memory();
    memcpy(op->buffer, data.data, op->length);
    return net_begin(net_io(), op);
}

int64_t lynx_net_poll(int64_t timeout) {
    lynx_io *io = net_io();
    int64_t deadline = timeout < 0 ? -1 : lynx_time_ms() + timeout;
    for (;;) {
        if (io->finished_first != NULL) {
            lynx_io_op *op = io->finished_first;
            io->finished_first = op->next;
            if (io->finished_first == NULL) io->finished_last = NULL;
            op->next = NULL;
            return (int64_t)(intptr_t)op;
        }
        if (io->pending == NULL) return 0;
        int64_t left = deadline < 0 ? -1 : deadline - lynx_time_ms();
        if (deadline >= 0 && left < 0) return 0;
        int ready[64];
        int count = 0;
#if defined(__APPLE__)
        struct kevent events[64];
        struct timespec wait, *waiting = NULL;
        if (left >= 0) {
            wait.tv_sec = (time_t)(left / 1000);
            wait.tv_nsec = (long)(left % 1000) * 1000000;
            waiting = &wait;
        }
        int n = kevent(io->poller, NULL, 0, events, 64, waiting);
        for (int i = 0; i < n; i++) ready[count++] = (int)events[i].ident;
#else
        struct epoll_event events[64];
        int n = epoll_wait(io->poller, events, 64, left < 0 ? -1 : (int)left);
        for (int i = 0; i < n; i++) ready[count++] = events[i].data.fd;
#endif
        if (n == 0 && deadline >= 0) return 0;
        for (int i = 0; i < count; i++) {
            for (lynx_io_op *op = io->pending, *next; op != NULL; op = next) {
                next = op->next;
                if (op->socket == ready[i] && net_attempt(op)) net_finish(io, op);
            }
            net_watch(io, ready[i]);
        }
    }
}

#endif

int main(int argc, char **argv) {
#if defined(LYNX_GC)
    gc_init(&argc);
    lynx_gc_add_roots(&lynx_running, sizeof lynx_running);
#else
    /* Substrings point into the middle of their text, which must keep it alive. */
    GC_set_all_interior_pointers(1);
    GC_INIT();
    /* Threads that lynx:threading starts register themselves. */
    GC_allow_register_threads();
#endif
#if defined(_WIN32)
    /* Same bytes on every platform: no "\n" to "\r\n" translation, UTF-8 console output. */
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
    SetConsoleOutputCP(CP_UTF8);
#endif
    int code = lynx_program_main(argc, argv);
    fflush(stdout);
    return code;
}

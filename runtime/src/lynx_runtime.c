/*
 * The Lynx runtime, version 0 (docs/TASKS.md T5.2): program entry, strings, printing,
 * number formatting, and fatal errors.
 *
 * Its observable behaviour must match the IR interpreter (crates/lynx_ir/src/interp.rs):
 * the run tests execute every program through both and compare the output.
 *
 * Memory comes from the Boehm-Demers-Weiser garbage collector (runtime/bdwgc), which finds
 * pointers conservatively in the stack, registers, globals, and heap objects.
 */
#include "lynx.h"

#include "gc.h"

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <fcntl.h>
#include <io.h>
#include <windows.h>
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

static int32_t lynx_next_hash = 1;

void *lynx_new(const lynx_class *klass) {
    lynx_object *object = (lynx_object *)lynx_alloc_object(klass->size);
    object->klass = klass;
    object->hash = lynx_next_hash;
    lynx_next_hash = (int32_t)((uint32_t)lynx_next_hash + 1u);
    return object;
}

int32_t lynx_identity_hash(void *object) { return ((const lynx_object *)object)->hash; }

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

/* ----- String methods: same behaviour as string_op in crates/lynx_ir/src/interp.rs ----- */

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

void lynx_index_out_of_bounds(int32_t index, int32_t length) {
    char message[128];
    snprintf(message, sizeof message,
             "index %" PRId32 " is out of range for an array of length %" PRId32, index, length);
    lynx_raise_text(LYNX_INDEX, message);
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

/* ----- Exceptions (Specification 20): a stack of setjmp handlers ----- */

static lynx_handler *lynx_handlers = NULL;
static void *lynx_exception = NULL;

/* The running functions, for stack traces; deeper calls are counted but not named. */
#define LYNX_TRACE_MAX 4096
static const char *lynx_trace[LYNX_TRACE_MAX];
static int32_t lynx_trace_depth = 0;

void lynx_push_handler(lynx_handler *handler) {
    handler->previous = lynx_handlers;
    handler->trace_depth = lynx_trace_depth;
    lynx_handlers = handler;
}

void lynx_pop_handler(void) { lynx_handlers = lynx_handlers->previous; }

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

void *lynx_caught(void) { return lynx_exception; }

void lynx_trace_push(const char *name) {
    if (lynx_trace_depth >= 0 && lynx_trace_depth < LYNX_TRACE_MAX) {
        lynx_trace[lynx_trace_depth] = name;
    }
    lynx_trace_depth++;
}

void lynx_trace_pop(void) { lynx_trace_depth--; }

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
    int len = snprintf(hash, sizeof hash, "@%" PRIx32, (uint32_t)header->hash);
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

int main(int argc, char **argv) {
    /* Substrings point into the middle of their text, which must keep it alive. */
    GC_set_all_interior_pointers(1);
    GC_INIT();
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

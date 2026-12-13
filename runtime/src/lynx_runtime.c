/*
 * The Lynx runtime, version 0 (docs/TASKS.md T5.2): program entry, strings, printing,
 * number formatting, and fatal errors.
 *
 * Its observable behaviour must match the IR interpreter (crates/lynx_ir/src/interp.rs):
 * the run tests execute every program through both and compare the output.
 *
 * shortcut: strings are allocated with malloc and never freed; the garbage collector
 * replaces this in Phase 8.
 */
#include "lynx.h"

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

void lynx_overflow(void) { lynx_fatal("Uncaught OverflowException: integer overflow"); }

void lynx_division_by_zero(void) { lynx_fatal("Uncaught ArithmeticException: division by zero"); }

void lynx_unreachable(void) { lynx_fatal("Internal error: reached unreachable code"); }

static char *lynx_alloc(size_t size) {
    char *memory = (char *)malloc(size == 0 ? 1 : size);
    if (memory == NULL) {
        lynx_fatal("Fatal error: out of memory");
    }
    return memory;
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
 * Shortest "%g" text that reads back as the same value, ".0" added to whole numbers.
 * shortcut: provisional rules from Phase 4; T6.3 settles the final format.
 */
static lynx_str lynx_format_float(double value, int max_precision, bool single) {
    char buffer[64];
    if (value != value) return lynx_str_lit("NaN", 3);
    if (value == INFINITY) return lynx_str_lit("Infinity", 8);
    if (value == -INFINITY) return lynx_str_lit("-Infinity", 9);
    int len = 0;
    for (int precision = 1; precision <= max_precision; precision++) {
        len = snprintf(buffer, sizeof buffer, "%.*g", precision, value);
        bool round_trips = single ? (double)strtof(buffer, NULL) == value : strtod(buffer, NULL) == value;
        if (round_trips) break;
    }
    if (strchr(buffer, '.') == NULL && strchr(buffer, 'e') == NULL) {
        buffer[len++] = '.';
        buffer[len++] = '0';
        buffer[len] = '\0';
    }
    return lynx_str_copy(buffer, (size_t)len);
}

lynx_str lynx_str_from_f64(double value) { return lynx_format_float(value, 17, false); }

lynx_str lynx_str_from_f32(float value) { return lynx_format_float((double)value, 9, true); }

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

void lynx_print(lynx_str text) {
    if (text.len > 0) fwrite(text.data, 1, (size_t)text.len, stdout);
}

void lynx_println(lynx_str text) {
    lynx_print(text);
    fputc('\n', stdout);
}

void lynx_println_empty(void) { fputc('\n', stdout); }

int main(int argc, char **argv) {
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

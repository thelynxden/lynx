/*
 * The libatomic_ops primitives the garbage collector (runtime/bdwgc) uses with threads,
 * for Microsoft's C compiler, which lacks the `__atomic` builtins that Clang and GCC
 * builds use instead (GC_BUILTIN_ATOMIC). Only MSVC builds of the runtime include this
 * file. Read-modify-write operations are full barriers; plain loads and stores are
 * relaxed, as in gc_atomic_ops.h.
 */
#ifndef LYNX_MSVC_ATOMIC_OPS_H
#define LYNX_MSVC_ATOMIC_OPS_H

#include <intrin.h>
#include <stddef.h>

typedef size_t AO_t;
typedef unsigned char AO_TS_t;

#define AO_INLINE static __inline
#define AO_TS_CLEAR 0
#define AO_TS_SET 1
#define AO_TS_INITIALIZER (AO_TS_t)AO_TS_CLEAR

#define AO_compiler_barrier() _ReadWriteBarrier()

AO_INLINE void AO_nop_full(void) {
    volatile __int64 fence = 0;
    (void)_InterlockedOr64(&fence, 0);
}
#define AO_HAVE_nop_full

#define AO_CLEAR(p) (void)_InterlockedExchange8((volatile char *)(p), 0)
#define AO_test_and_set_acquire(p) (AO_TS_t) _InterlockedExchange8((volatile char *)(p), 1)
#define AO_HAVE_test_and_set_acquire

#define AO_fetch_and_add(p, v) \
    (AO_t) _InterlockedExchangeAdd64((volatile __int64 *)(p), (__int64)(v))
#define AO_HAVE_fetch_and_add
#define AO_fetch_and_add1(p) AO_fetch_and_add(p, 1)
#define AO_HAVE_fetch_and_add1

#define AO_or(p, v) (void)_InterlockedOr64((volatile __int64 *)(p), (__int64)(v))
#define AO_HAVE_or

#define AO_load(p) (*(volatile AO_t *)(p))
#define AO_HAVE_load
#define AO_load_acquire(p) \
    (AO_t) _InterlockedCompareExchange64((volatile __int64 *)(p), 0, 0)
#define AO_HAVE_load_acquire
#define AO_load_acquire_read(p) AO_load_acquire(p)
#define AO_HAVE_load_acquire_read

#define AO_store(p, v) (void)(*(volatile AO_t *)(p) = (AO_t)(v))
#define AO_HAVE_store
#define AO_store_release(p, v) (void)_InterlockedExchange64((volatile __int64 *)(p), (__int64)(v))
#define AO_HAVE_store_release
#define AO_store_release_write(p, v) AO_store_release(p, v)
#define AO_HAVE_store_release_write

#define AO_char_load(p) (*(volatile unsigned char *)(p))
#define AO_HAVE_char_load
#define AO_char_store(p, v) (void)(*(volatile unsigned char *)(p) = (unsigned char)(v))
#define AO_HAVE_char_store

AO_INLINE int AO_compare_and_swap(volatile AO_t *p, AO_t old_value, AO_t new_value) {
    return (AO_t)_InterlockedCompareExchange64((volatile __int64 *)p, (__int64)new_value,
                                               (__int64)old_value) == old_value;
}
#define AO_HAVE_compare_and_swap
#define AO_compare_and_swap_release(p, o, n) AO_compare_and_swap(p, o, n)
#define AO_HAVE_compare_and_swap_release

#endif

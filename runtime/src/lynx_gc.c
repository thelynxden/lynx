/*
 * The garbage collector of LLVM builds (docs/Architecture.md §6, docs/TASKS.md T23.3),
 * included by lynx_runtime.c when LYNX_GC is defined. C backend builds keep the Boehm
 * collector.
 *
 * Nothing moves:
 * - Small objects live in 64 KiB blocks of equal cells, one size class per block; larger
 *   ones get a region each. Every object has an 8-byte header (gc_header) just before it.
 *   A page map finds the block of any address, so a pointer into an object (a substring
 *   into its text) keeps the object alive.
 * - Lynx objects and arrays are scanned precisely, through the pointer offsets the compiler
 *   emits (lynx_class.layout, lynx_array.layout). The runtime's own memory is scanned
 *   conservatively, every word.
 * - Compiled code allocates small objects itself: it takes the first cell of a list of free
 *   cells that each thread has for each size class (lynx_gc_cells), and calls the runtime
 *   when the list is empty. The cells come from a block only that thread uses.
 * - Generations by sticky marks: an object that survives a collection stays marked and
 *   is old. A minor collection marks from the roots, the remembered set (old objects a
 *   pointer was stored into: the compiler's write barrier calls lynx_gc_remember first),
 *   and the old runtime objects (the runtime stores pointers without a barrier). A mark is
 *   the number of the full collection it belongs to (gc_epoch), so a full collection
 *   clears every mark by starting a new number.
 * - A collection only marks and counts. The thread that next allocates from a block frees
 *   its unmarked cells (gc_sweep_block), and blocks without a marked cell are reused or
 *   given back to the system without looking at their cells.
 * - While little of the heap needs tracing, every collection is full: it costs no more than
 *   a minor one, and frees old objects that died, with the large arrays they refer to.
 * - Roots: each thread's stack and registers and its runtime state, scanned
 *   conservatively, and the regions given to lynx_gc_add_roots (the program's globals, the
 *   runtime's list of starting threads).
 * - The collecting thread holds the heap lock and stops the others wherever they are
 *   (SuspendThread on Windows, a signal elsewhere), so compiled code needs no safepoints.
 *   A thread stopped in the middle of an allocation is safe: it allocates from blocks only
 *   it uses, which are not swept while it does. While the world is stopped, memory comes
 *   only from the operating system: a stopped thread may hold malloc's lock.
 *
 * LYNX_GC_STATS=1 prints the collections and their pauses at exit; LYNX_GC_PROFILE=1 prints
 * where the time went, for `cargo xtask bench --profile`; LYNX_GC_STRESS=N
 * collects every N allocations; LYNX_GC_VERIFY=1 checks after every minor collection that
 * a full trace finds no live object it left unmarked.
 */

#include <setjmp.h>
#if defined(_MSC_VER)
#include <intrin.h>
#endif
#include <stddef.h>
#if !defined(_WIN32)
#include <sched.h>
#include <signal.h>
#include <sys/mman.h>
#endif

#if defined(_MSC_VER)
#define GC_NOINLINE __declspec(noinline)
#define GC_COMPILER_FENCE() _ReadWriteBarrier()
#else
#define GC_NOINLINE __attribute__((noinline))
#define GC_COMPILER_FENCE() __asm__ volatile("" ::: "memory")
#endif

enum { GC_FREE, GC_ATOMIC, GC_CONSERVATIVE, GC_OBJECT, GC_ARRAY };

typedef struct gc_header {
    uint8_t kind;
    /* gc_epoch when the object is marked. */
    uint8_t mark;
    /* 1 when the object is old, may hold pointers, and is not in the remembered set: a
     * pointer stored into it must call lynx_gc_remember first. The LLVM backend's write
     * barrier reads this byte 6 bytes before the object (`BARRIER_OFFSET`). */
    uint8_t barrier;
    /* Reached by LYNX_GC_VERIFY's full trace. */
    uint8_t verify;
    uint32_t unused;
} gc_header;

_Static_assert(sizeof(gc_header) == 8, "the header is 8 bytes");
_Static_assert(offsetof(gc_header, barrier) == 2, "the write barrier reads byte 2");

#define GC_GRANULE_SHIFT 16
#define GC_GRANULE ((size_t)1 << GC_GRANULE_SHIFT)
#define GC_SMALL_MAX 32736
#define GC_CLASSES 39
/* Collections: a minor one after gc_young bytes (or a quarter of the live ones), a full
 * one when the live bytes pass twice what the last full one left, or GC_MIN_FULL.
 * gc_young doubles while over a quarter of the new bytes survive, as marking them is then
 * most of the work and waiting lets more of them die, and halves again when few do. */
#define GC_MIN_YOUNG ((size_t)8 << 20)
#define GC_MAX_YOUNG ((size_t)32 << 20)
#define GC_MIN_FULL ((size_t)32 << 20)
/* Freed regions of large objects kept for reuse, in bytes: a growing array asks for the
 * same sizes again and again, and the system's fresh pages cost far more than zeroing. */
#define GC_LARGE_RESERVE ((size_t)16 << 20)
/* A freed large region goes back to the system when it is still unused after this many full
 * collections. Those are frequent in programs with little to trace, and new memory from the
 * system costs a page fault for every 4 KiB. */
#define GC_SPARE_AGE 8
/* With fewer bytes than this to trace, collections are full, and also start after
 * GC_LARGE_YOUNG bytes of large objects: reusing memory that is still in the cache is worth
 * far more than the pause. */
#define GC_CHEAP_TRACE ((size_t)1 << 20)
#define GC_LARGE_YOUNG ((size_t)2 << 20)
/* Blocks come from arenas of this size, which Linux can back with one huge page. */
#define GC_ARENA ((size_t)2 << 20)
/* Old objects a thread remembers before it takes the lock to hand them over. */
#define GC_REMEMBER_BUFFER 256
/* Objects whose headers are being fetched into the cache while others are marked. */
#define GC_PREFETCH 16

static const uint16_t gc_class_size[GC_CLASSES] = {
    16,  32,  48,  64,  80,  96,  112, 128,  144,  160,  176,  192,  208,  224,
    240, 256, 320, 384, 448, 512, 640, 768, 896, 1024, 1280, 1536, 1792, 2048,
    /* A block's room split 24, 20, 16, 12, 10, 8, 6, 5, 4, 3, and 2 ways. */
    2720, 3264, 4080, 5456, 6544, 8176, 10912, 13088, 16368, 21824, 32736};
/* The class for each size in 16-byte steps. */
static uint8_t gc_class_of[GC_SMALL_MAX / 16 + 1];

/* A block of small cells, or a large object: the descriptor at the start of its region. */
typedef struct gc_chunk {
    char *cells;
    char *end;
    /* Cell size, header included; a large object's region size. */
    size_t cell;
    /* Free cells that are not in the owner's lynx_gc_cells. */
    gc_header *free;
    /* 2^32 / cell, rounded up: finds a cell's index without dividing. */
    uint32_t inverse;
    uint16_t count;
    uint16_t marked;
    uint8_t cls;
    uint8_t large;
    /* A thread allocates from it: the collector leaves its cells alone. */
    uint8_t owned;
    /* It handed out cells since the last collection. */
    uint8_t dirty;
    /* Its unmarked cells are not in a free list yet. */
    uint8_t unswept;
    /* In its class's list of blocks with free cells. */
    uint8_t queued;
    struct gc_chunk *next;
    struct gc_chunk *all;
} gc_chunk;

#define GC_CHUNK_HEAD ((sizeof(gc_chunk) + 15) & ~(size_t)15)
_Static_assert(GC_CHUNK_HEAD + 2 * GC_SMALL_MAX <= GC_GRANULE, "two of the largest cells fit");

#if defined(_MSC_VER) && !defined(__clang__)
/* On ARM64, CONTEXT is aligned to 16 bytes, so the struct is padded: that is fine. */
#pragma warning(push)
#pragma warning(disable : 4324)
#endif
typedef struct gc_thread {
    gc_chunk *current[GC_CLASSES];
    /* The stack's highest address that holds Lynx values, and its lowest while stopped. */
    char *bottom;
    char *top;
    /* The thread's runtime state (lynx_thread_state). */
    void *state;
    size_t state_size;
    /* LYNX_GC_STRESS: allocations until the next collection. */
    int32_t countdown;
    /* Old objects that pointers were stored into, not yet in gc_remembered. */
    gc_header *remembered[GC_REMEMBER_BUFFER];
    uint32_t remembered_count;
    /* The one lynx_gc_remember is adding right now. */
    gc_header *remembering;
    /* LYNX_GC_PROFILE: cells it was given, and nanoseconds in gc_alloc_slow, without
     * collections, and sweeping blocks. */
    uint64_t cells;
    uint64_t slow_time;
    uint64_t sweep_time;
#if defined(_WIN32)
    HANDLE handle;
    CONTEXT context;
#else
    pthread_t id;
#endif
    struct gc_thread *next;
} gc_thread;
#if defined(_MSC_VER) && !defined(__clang__)
#pragma warning(pop)
#endif

typedef struct gc_vec {
    void **items;
    size_t count;
    size_t capacity;
} gc_vec;

#if defined(_WIN32)
static SRWLOCK gc_lock = SRWLOCK_INIT;
#define GC_LOCK() AcquireSRWLockExclusive(&gc_lock)
#define GC_UNLOCK() ReleaseSRWLockExclusive(&gc_lock)
#else
static pthread_mutex_t gc_lock = PTHREAD_MUTEX_INITIALIZER;
#define GC_LOCK() pthread_mutex_lock(&gc_lock)
#define GC_UNLOCK() pthread_mutex_unlock(&gc_lock)
#endif

/* Address bits 32 to 47, then 16 to 31: the chunk of each 64 KiB granule. */
static gc_chunk **gc_map[1 << 16];
static gc_thread *gc_threads;
static LYNX_THREAD_LOCAL gc_thread *gc_self;
/* The thread's free cells of each class, linked through their first word after the header.
 * The LLVM backend's code for `new` takes them itself (emit.rs, `new_object`). */
LYNX_THREAD_LOCAL gc_header *lynx_gc_cells[GC_CLASSES];
static gc_chunk *gc_available[GC_CLASSES];
static gc_chunk *gc_blocks;
static gc_chunk *gc_large;
/* Root regions: start, then size. */
static gc_vec gc_roots;
static gc_vec gc_remembered;
/* Blocks given back to the system, whose addresses are still reserved. */
static gc_vec gc_free_blocks;
static char *gc_arena, *gc_arena_end;
/* Old runtime (conservative) objects, scanned by every minor collection. */
static gc_vec gc_runtime_old;
static gc_vec gc_stack;
static size_t gc_allocated, gc_large_allocated;
/* Marked bytes, without large objects that hold no pointers. */
static size_t gc_traced;
static size_t gc_heap;
static size_t gc_heap_peak;
/* Marked bytes: what the last collection left. */
static size_t gc_old;
static size_t gc_young = GC_MIN_YOUNG;
static uint8_t gc_epoch = 1;
static size_t gc_full_at = GC_MIN_FULL;
static int32_t gc_stress;
static bool gc_verify;
static bool gc_verifying;
static uint64_t gc_counts[2], gc_pause_total, gc_pause_max, gc_mark_total, gc_sweep_total, gc_sweep_time;
static bool gc_profile;
static uint64_t gc_start_time, gc_alloc_time;
/* Nanoseconds a fast allocation takes, as gc_calibrate measured. */
static double gc_cell_time;

LYNX_NORETURN static void gc_out_of_memory(void) { lynx_fatal("Fatal error: out of memory"); }

static uint64_t gc_now(void) {
#if defined(_WIN32)
    LARGE_INTEGER count, frequency;
    QueryPerformanceCounter(&count);
    QueryPerformanceFrequency(&frequency);
    return (uint64_t)((double)count.QuadPart * 1e9 / (double)frequency.QuadPart);
#else
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint64_t)now.tv_sec * 1000000000u + (uint64_t)now.tv_nsec;
#endif
}

/* Zeroed memory aligned to `align`, a granule or more; `size` is a multiple of a granule. */
static void *gc_os_alloc_aligned(size_t size, size_t align) {
#if defined(_WIN32)
    /* VirtualAlloc's allocation granularity is 64 KiB, and only Linux gains from more. */
    (void)align;
    return VirtualAlloc(NULL, size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
#else
    size_t extra = size + align;
    char *memory = (char *)mmap(NULL, extra, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (memory == (char *)MAP_FAILED) return NULL;
    uintptr_t aligned = ((uintptr_t)memory + align - 1) & ~(uintptr_t)(align - 1);
    size_t head = aligned - (uintptr_t)memory;
    if (head > 0) munmap(memory, head);
    if (extra - head - size > 0) munmap((char *)aligned + size, extra - head - size);
    return (void *)aligned;
#endif
}

static void *gc_os_alloc(size_t size) { return gc_os_alloc_aligned(size, GC_GRANULE); }

static void gc_os_free(void *memory, size_t size) {
#if defined(_WIN32)
    (void)size;
    VirtualFree(memory, 0, MEM_RELEASE);
#else
    munmap(memory, size);
#endif
}

/* Freed large regions, `cell` bytes each, in neither the page map nor gc_large. */
static gc_chunk *gc_spare;
static size_t gc_spare_bytes;

/* A spare region of exactly `region` bytes, not zeroed; NULL when there is none. */
static gc_chunk *gc_take_spare(size_t region) {
    for (gc_chunk **link = &gc_spare; *link != NULL; link = &(*link)->next) {
        gc_chunk *chunk = *link;
        if (chunk->cell != region) continue;
        *link = chunk->next;
        gc_spare_bytes -= region;
        return chunk;
    }
    return NULL;
}

static void gc_vec_push(gc_vec *vec, void *item) {
    if (vec->count == vec->capacity) {
        size_t capacity = vec->capacity == 0 ? GC_GRANULE / sizeof(void *) : vec->capacity * 2;
        void **items = (void **)gc_os_alloc(capacity * sizeof(void *));
        if (items == NULL) gc_out_of_memory();
        if (vec->count > 0) memcpy(items, vec->items, vec->count * sizeof(void *));
        if (vec->items != NULL) gc_os_free(vec->items, vec->capacity * sizeof(void *));
        vec->items = items;
        vec->capacity = capacity;
    }
    vec->items[vec->count++] = item;
}

/* Memory for one block, zeroed. */
static gc_chunk *gc_block_alloc(void) {
    if (gc_free_blocks.count > 0) {
        void *block = gc_free_blocks.items[--gc_free_blocks.count];
#if defined(_WIN32)
        block = VirtualAlloc(block, GC_GRANULE, MEM_COMMIT, PAGE_READWRITE);
        if (block == NULL) gc_out_of_memory();
#endif
        return (gc_chunk *)block;
    }
    if (gc_arena == gc_arena_end) {
        gc_arena = (char *)gc_os_alloc_aligned(GC_ARENA, GC_ARENA);
        if (gc_arena == NULL) gc_out_of_memory();
        gc_arena_end = gc_arena + GC_ARENA;
#if defined(__linux__) && defined(MADV_HUGEPAGE)
        /* Not for a small heap, which would only take more memory. */
        if (gc_heap >= 2 * GC_ARENA) madvise(gc_arena, GC_ARENA, MADV_HUGEPAGE);
#endif
    }
    gc_chunk *block = (gc_chunk *)gc_arena;
    gc_arena += GC_GRANULE;
    return block;
}

/* Gives a block's memory back to the system, and keeps its addresses. */
static void gc_block_free(gc_chunk *block) {
#if defined(_WIN32)
    VirtualFree(block, GC_GRANULE, MEM_DECOMMIT);
#elif defined(__linux__)
    madvise(block, GC_GRANULE, MADV_DONTNEED);
#else
    /* MADV_DONTNEED zeroes the memory only on Linux. */
    if (mmap(block, GC_GRANULE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_FIXED, -1, 0) ==
        MAP_FAILED) {
        gc_out_of_memory();
    }
#endif
    gc_vec_push(&gc_free_blocks, block);
}

static void gc_map_set(char *start, size_t size, gc_chunk *chunk) {
    for (uintptr_t at = (uintptr_t)start; at < (uintptr_t)start + size; at += GC_GRANULE) {
        if ((at >> 48) != 0) lynx_fatal("Fatal error: memory outside the collector's range");
        gc_chunk **leaf = gc_map[at >> 32];
        if (leaf == NULL) {
            leaf = (gc_chunk **)gc_os_alloc(((size_t)1 << 16) * sizeof(gc_chunk *));
            if (leaf == NULL) gc_out_of_memory();
            gc_map[at >> 32] = leaf;
        }
        leaf[(at >> GC_GRANULE_SHIFT) & 0xFFFF] = chunk;
    }
}

/* The live object `pointer` points into, if any. */
static gc_header *gc_find(uintptr_t pointer, gc_chunk **chunk_out) {
    if ((pointer >> 48) != 0) return NULL;
    gc_chunk **leaf = gc_map[pointer >> 32];
    if (leaf == NULL) return NULL;
    gc_chunk *chunk = leaf[(pointer >> GC_GRANULE_SHIFT) & 0xFFFF];
    if (chunk == NULL || pointer < (uintptr_t)chunk->cells || pointer >= (uintptr_t)chunk->end) {
        return NULL;
    }
    gc_header *header;
    if (chunk->large) {
        header = (gc_header *)chunk->cells;
    } else {
        size_t index = ((pointer - (uintptr_t)chunk->cells) * chunk->inverse) >> 32;
        header = (gc_header *)(chunk->cells + index * chunk->cell);
    }
    if (header->kind == GC_FREE) return NULL;
    if (chunk_out != NULL) *chunk_out = chunk;
    return header;
}

static void gc_scan(gc_header *header);

LYNX_NORETURN static void gc_lost(gc_header *header) {
    fprintf(stderr,
            "lynx gc: a minor collection left a live object unmarked (kind %d); "
            "a pointer was stored without the write barrier\n",
            header->kind);
    fflush(stderr);
    abort();
}

static void gc_mark(gc_header *header, gc_chunk *chunk) {
    if (gc_verifying) {
        if (header->verify) return;
        header->verify = 1;
        if (header->mark != gc_epoch) gc_lost(header);
    } else {
        if (header->mark == gc_epoch) return;
        header->mark = gc_epoch;
        chunk->marked++;
        gc_old += chunk->cell;
        if (!chunk->large || header->kind != GC_ATOMIC) gc_traced += chunk->cell;
        if (header->kind == GC_ATOMIC) return;
        header->barrier = 1;
        if (header->kind == GC_CONSERVATIVE) gc_vec_push(&gc_runtime_old, header);
    }
    if (header->kind != GC_ATOMIC) gc_vec_push(&gc_stack, header);
}

#if defined(_MSC_VER) && !defined(__clang__)
#if defined(_M_ARM64)
#define GC_FETCH(address) __prefetch(address)
#else
#define GC_FETCH(address) _mm_prefetch((const char *)(address), _MM_HINT_T0)
#endif
#else
#define GC_FETCH(address) __builtin_prefetch(address)
#endif

/* Pointers wait here while their cells come into the cache. */
static uintptr_t gc_waiting[GC_PREFETCH];
static uint32_t gc_waiting_at;

static void gc_visit_now(uintptr_t pointer) {
    gc_chunk *chunk;
    gc_header *header = gc_find(pointer, &chunk);
    if (header != NULL) gc_mark(header, chunk);
}

static inline void gc_visit(void *pointer) {
    uintptr_t at = (uintptr_t)pointer;
    if (at < GC_GRANULE || (at >> 48) != 0) return;
    gc_chunk **leaf = gc_map[at >> 32];
    if (leaf == NULL) return;
    gc_chunk *chunk = leaf[(at >> GC_GRANULE_SHIFT) & 0xFFFF];
    if (chunk == NULL) return;
    if (chunk->large) {
        gc_visit_now(at);
        return;
    }
    /* Most pointers are to the start of an object, right after its header. */
    GC_FETCH((const void *)(at - sizeof(gc_header)));
    uint32_t slot = gc_waiting_at++ % GC_PREFETCH;
    uintptr_t ready = gc_waiting[slot];
    gc_waiting[slot] = at;
    if (ready != 0) gc_visit_now(ready);
}

static void gc_scan_range(const char *from, const char *to) {
    uintptr_t at = ((uintptr_t)from + sizeof(void *) - 1) & ~(uintptr_t)(sizeof(void *) - 1);
    for (; at + sizeof(void *) <= (uintptr_t)to; at += sizeof(void *)) {
        gc_visit(*(void *const *)at);
    }
}

static void gc_scan(gc_header *header) {
    char *object = (char *)(header + 1);
    switch (header->kind) {
    case GC_CONSERVATIVE: {
        gc_chunk *chunk = NULL;
        gc_find((uintptr_t)header, &chunk);
        char *end = chunk->large ? chunk->end : (char *)header + chunk->cell;
        gc_scan_range(object, end);
        break;
    }
    case GC_OBJECT: {
        const lynx_class *klass = ((const lynx_object *)object)->klass;
        if (klass == NULL || klass->layout == NULL) break;
        const lynx_layout *layout = klass->layout;
        for (int32_t i = 0; i < layout->count; i++) {
            gc_visit(*(void **)(object + layout->offsets[i]));
        }
        break;
    }
    case GC_ARRAY: {
        const lynx_array *array = (const lynx_array *)object;
        const lynx_layout *layout = array->layout;
        if (layout == NULL) break;
        const char *data = (const char *)LYNX_ARRAY_DATA(array);
        for (int32_t i = 0; i < array->length; i++, data += layout->size) {
            for (int32_t k = 0; k < layout->count; k++) {
                gc_visit(*(void *const *)(data + layout->offsets[k]));
            }
        }
        break;
    }
    default:
        break;
    }
}

static void gc_drain(void) {
    for (;;) {
        while (gc_stack.count > 0) gc_scan((gc_header *)gc_stack.items[--gc_stack.count]);
        for (int i = 0; i < GC_PREFETCH; i++) {
            uintptr_t ready = gc_waiting[i];
            gc_waiting[i] = 0;
            if (ready != 0) gc_visit_now(ready);
        }
        if (gc_stack.count == 0) return;
    }
}

static void gc_scan_roots(bool old_sets) {
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        /* The collecting thread's top is gc_collect's frame, its registers saved there. */
        gc_scan_range(t->top, t->bottom);
#if defined(_WIN32)
        if (t != gc_self) {
            gc_scan_range((const char *)&t->context, (const char *)(&t->context + 1));
        }
#endif
        if (t->state != NULL) {
            gc_scan_range((const char *)t->state, (const char *)t->state + t->state_size);
        }
    }
    for (size_t i = 0; i + 1 < gc_roots.count; i += 2) {
        const char *start = (const char *)gc_roots.items[i];
        gc_scan_range(start, start + (size_t)gc_roots.items[i + 1]);
    }
    if (old_sets) {
        for (size_t i = 0; i < gc_remembered.count; i++) gc_scan((gc_header *)gc_remembered.items[i]);
        /* Objects promoted while this runs are scanned from the mark stack. */
        size_t old = gc_runtime_old.count;
        for (size_t i = 0; i < old; i++) gc_scan((gc_header *)gc_runtime_old.items[i]);
    }
}

#if !defined(_WIN32)
#define GC_SIG_SUSPEND SIGUSR1
#define GC_SIG_RESTART SIGUSR2
static int gc_stopping;
static int gc_acks;
static int gc_signalled;

static void gc_suspend_handler(int signal_number) {
    (void)signal_number;
    int saved = errno;
    gc_thread *self = gc_self;
    char here = 0;
    /* The registers the signal interrupted are in the signal frame, above this one. */
    if (self != NULL) self->top = &here;
    __atomic_add_fetch(&gc_acks, 1, __ATOMIC_SEQ_CST);
    sigset_t mask;
    sigfillset(&mask);
    sigdelset(&mask, GC_SIG_RESTART);
    while (__atomic_load_n(&gc_stopping, __ATOMIC_SEQ_CST)) sigsuspend(&mask);
    __atomic_add_fetch(&gc_acks, 1, __ATOMIC_SEQ_CST);
    errno = saved;
}

static void gc_restart_handler(int signal_number) { (void)signal_number; }
#endif

static void gc_stop_world(void) {
#if defined(_WIN32)
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        if (t == gc_self) continue;
        if (SuspendThread(t->handle) == (DWORD)-1) lynx_fatal("Fatal error: cannot stop a thread");
        t->context.ContextFlags = CONTEXT_INTEGER | CONTEXT_CONTROL;
        /* Returns once the thread has really stopped. */
        if (!GetThreadContext(t->handle, &t->context)) lynx_fatal("Fatal error: cannot stop a thread");
#if defined(_M_ARM64) || defined(__aarch64__)
        t->top = (char *)t->context.Sp;
#else
        t->top = (char *)t->context.Rsp;
#endif
    }
#else
    __atomic_store_n(&gc_acks, 0, __ATOMIC_SEQ_CST);
    __atomic_store_n(&gc_stopping, 1, __ATOMIC_SEQ_CST);
    gc_signalled = 0;
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        if (t == gc_self) continue;
        if (pthread_kill(t->id, GC_SIG_SUSPEND) != 0) lynx_fatal("Fatal error: cannot stop a thread");
        gc_signalled++;
    }
    while (__atomic_load_n(&gc_acks, __ATOMIC_SEQ_CST) < gc_signalled) sched_yield();
#endif
}

static void gc_start_world(void) {
#if defined(_WIN32)
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        if (t != gc_self) ResumeThread(t->handle);
    }
#else
    __atomic_store_n(&gc_acks, 0, __ATOMIC_SEQ_CST);
    __atomic_store_n(&gc_stopping, 0, __ATOMIC_SEQ_CST);
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        if (t != gc_self) pthread_kill(t->id, GC_SIG_RESTART);
    }
    /* No thread may still be in the handler when the next collection signals it. */
    while (__atomic_load_n(&gc_acks, __ATOMIC_SEQ_CST) < gc_signalled) sched_yield();
#endif
}

/* Every cell of every block and every large object. */
#define GC_EACH_CELL(chunk, header, body)                                                    \
    for (gc_chunk *chunk = gc_blocks; chunk != NULL; chunk = chunk->all) {                   \
        for (char *at_ = chunk->cells; at_ < chunk->end; at_ += chunk->cell) {               \
            gc_header *header = (gc_header *)at_;                                            \
            body                                                                             \
        }                                                                                    \
    }                                                                                        \
    for (gc_chunk *chunk = gc_large; chunk != NULL; chunk = chunk->next) {                   \
        gc_header *header = (gc_header *)chunk->cells;                                       \
        body                                                                                 \
    }

/* After LYNX_GC_VERIFY's full trace. */
static void gc_check(void) {
    gc_verifying = true;
    gc_scan_roots(false);
    gc_drain();
    gc_verifying = false;
    GC_EACH_CELL(chunk, header, { header->verify = 0; })
}

/* Frees a block's unmarked cells, for the thread that owns it. Another thread may collect
 * meanwhile, which can stop this one anywhere: a mark is read with the epoch it belongs to. */
static void gc_sweep_block(gc_chunk *chunk) {
    gc_header *free = NULL;
    uint32_t count = 0;
    for (char *at = chunk->end - chunk->cell; at >= chunk->cells; at -= chunk->cell) {
        gc_header *header = (gc_header *)at;
        if (header->kind != GC_FREE) {
            uint8_t epoch, mark;
            do {
                epoch = *(volatile uint8_t *)&gc_epoch;
                mark = *(volatile uint8_t *)&header->mark;
            } while (epoch != *(volatile uint8_t *)&gc_epoch);
            if (mark == epoch) continue;
            header->kind = GC_FREE;
        }
        *(gc_header **)(header + 1) = free;
        free = header;
        count++;
    }
    chunk->free = free;
    chunk->unswept = 0;
    gc_self->cells += count;
}

/* After marking: which blocks have cells to free, and which are empty. */
static void gc_finish(bool full) {
    if (full) {
        for (int c = 0; c < GC_CLASSES; c++) gc_available[c] = NULL;
    }
    for (gc_chunk **link = &gc_blocks; *link != NULL;) {
        gc_chunk *chunk = *link;
        if (chunk->owned || (!full && !chunk->dirty)) {
            link = &chunk->all;
            continue;
        }
        if (full && chunk->marked == 0 && !chunk->dirty) {
            /* Empty, and nothing used it since the last collection: back to the system. */
            *link = chunk->all;
            gc_map_set((char *)chunk, GC_GRANULE, NULL);
            gc_heap -= GC_GRANULE;
            gc_block_free(chunk);
            continue;
        }
        chunk->dirty = 0;
        chunk->unswept = 1;
        if (full) chunk->queued = 0;
        if (chunk->marked < chunk->count && !chunk->queued) {
            chunk->next = gc_available[chunk->cls];
            gc_available[chunk->cls] = chunk;
            chunk->queued = 1;
        }
        link = &chunk->all;
    }
    /* What nothing has reused for a while goes back to the system. */
    for (gc_chunk **link = &gc_spare; full && *link != NULL;) {
        gc_chunk *chunk = *link;
        if (++chunk->marked < GC_SPARE_AGE) {
            link = &chunk->next;
            continue;
        }
        *link = chunk->next;
        gc_spare_bytes -= chunk->cell;
        gc_heap -= chunk->cell;
        gc_os_free(chunk, chunk->cell);
    }
    for (gc_chunk **link = &gc_large; *link != NULL;) {
        gc_chunk *chunk = *link;
        if (((gc_header *)chunk->cells)->mark == gc_epoch) {
            link = &chunk->next;
            continue;
        }
        *link = chunk->next;
        gc_map_set((char *)chunk, chunk->cell, NULL);
        if (chunk->cell <= GC_LARGE_RESERVE - gc_spare_bytes) {
            chunk->marked = 0;
            chunk->next = gc_spare;
            gc_spare = chunk;
            gc_spare_bytes += chunk->cell;
            continue;
        }
        gc_heap -= chunk->cell;
        gc_os_free(chunk, chunk->cell);
    }
}

/* With the lock held. The collecting thread's stack is scanned from this frame, the same
 * for marking and for LYNX_GC_VERIFY's trace: below it lie only the collector's own
 * frames and stale values. */
static GC_NOINLINE void gc_collect(bool full) {
    jmp_buf registers;
#if !defined(_MSC_VER)
    /* Spills the callee-saved registers, which glibc's jmp_buf may hold mangled. */
    __builtin_unwind_init();
#endif
    setjmp(registers);
    char here = 0;
    gc_self->top = (char *)&registers < &here ? (char *)&registers : &here;
    uint64_t start = gc_now();
    gc_stop_world();
    size_t old_before = gc_old;
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        for (uint32_t i = 0; i < t->remembered_count; i++) {
            if (t->remembered[i] != NULL) gc_vec_push(&gc_remembered, t->remembered[i]);
            /* The thread may have been stopped while adding one: it then counts these again. */
            t->remembered[i] = NULL;
        }
        t->remembered_count = 0;
    }
    if (full) {
        if (++gc_epoch == 0) {
            /* The numbers start again: no old mark may look like a new one. */
            GC_EACH_CELL(chunk, header, { header->mark = 0; })
            gc_epoch = 1;
        }
        for (gc_chunk *chunk = gc_blocks; chunk != NULL; chunk = chunk->all) chunk->marked = 0;
        gc_old = gc_traced = 0;
        gc_remembered.count = 0;
        gc_runtime_old.count = 0;
    }
    gc_scan_roots(!full);
    gc_drain();
    uint64_t marked = gc_now();
    gc_mark_total += marked - start;
    if (!full && gc_verify) gc_check();
    gc_finish(full);
    /* The remembered objects are still old: the barrier applies to them again. */
    for (size_t i = 0; i < gc_remembered.count; i++) ((gc_header *)gc_remembered.items[i])->barrier = 1;
    gc_remembered.count = 0;
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        /* Its barrier goes off when the thread runs again, so it stays remembered. */
        if (t->remembering != NULL) gc_vec_push(&gc_remembered, t->remembering);
    }
    /* A collection that came early, for large objects or a stress test, says little. */
    if (gc_allocated >= gc_young) {
        size_t survived = gc_old > old_before ? gc_old - old_before : 0;
        if (survived > gc_allocated / 4) {
            if (gc_young < GC_MAX_YOUNG) gc_young *= 2;
        } else if (survived < gc_allocated / 16 && gc_young > GC_MIN_YOUNG) {
            gc_young /= 2;
        }
    }
    gc_allocated = 0;
    gc_large_allocated = 0;
    if (full) gc_full_at = gc_old * 2 > GC_MIN_FULL ? gc_old * 2 : GC_MIN_FULL;
    gc_start_world();
    uint64_t end = gc_now();
    uint64_t pause = end - start;
    gc_sweep_total += end - marked;
    gc_counts[full]++;
    gc_pause_total += pause;
    if (pause > gc_pause_max) gc_pause_max = pause;
}

static size_t gc_budget(void) { return gc_old / 4 > gc_young ? gc_old / 4 : gc_young; }

/* With the lock held: a block of class `cls` for this thread alone, which may have no free
 * cell once it is swept (a stale value on a stack can mark a dead object again). */
static gc_chunk *gc_take_block(unsigned cls) {
    gc_chunk *chunk = gc_available[cls];
    if (chunk != NULL) {
        gc_available[cls] = chunk->next;
        chunk->queued = 0;
    } else {
        chunk = gc_block_alloc();
        chunk->cell = gc_class_size[cls];
        chunk->inverse = (uint32_t)((((uint64_t)1 << 32) + chunk->cell - 1) / chunk->cell);
        chunk->cls = (uint8_t)cls;
        chunk->cells = (char *)chunk + GC_CHUNK_HEAD;
        chunk->count = (uint16_t)((GC_GRANULE - GC_CHUNK_HEAD) / chunk->cell);
        chunk->end = chunk->cells + chunk->count * chunk->cell;
        chunk->unswept = 1;
        chunk->all = gc_blocks;
        gc_blocks = chunk;
        gc_map_set((char *)chunk, GC_GRANULE, chunk);
        gc_heap += GC_GRANULE;
        if (gc_heap > gc_heap_peak) gc_heap_peak = gc_heap;
    }
    chunk->owned = 1;
    chunk->dirty = 1;
    gc_allocated += (size_t)(chunk->count - chunk->marked) * chunk->cell;
    return chunk;
}

static void *gc_init_cell(gc_header *header, size_t room, int kind, const void *layout) {
    char *object = (char *)(header + 1);
    memset(object, 0, room);
    if (kind == GC_OBJECT) {
        ((lynx_object *)object)->klass = (const lynx_class *)layout;
    } else if (kind == GC_ARRAY) {
        ((lynx_array *)object)->layout = (const lynx_layout *)layout;
    }
    header->mark = 0;
    header->barrier = 0;
    header->verify = 0;
    /* The collector sees the cell only once it has its kind. */
    GC_COMPILER_FENCE();
    header->kind = (uint8_t)kind;
    return object;
}

/* Whether to collect before allocating. With the lock held. */
static void gc_collect_if_due(gc_thread *self) {
    if (gc_stress > 0 && self->countdown <= 0) {
        self->countdown = gc_stress;
        gc_collect((gc_counts[0] + gc_counts[1]) % 4 == 3);
    } else if (gc_allocated >= gc_budget() ||
               (gc_large_allocated >= GC_LARGE_YOUNG && gc_traced < GC_CHEAP_TRACE)) {
        gc_collect(gc_old >= gc_full_at || gc_traced < GC_CHEAP_TRACE);
    }
}

/* As the layout of a GC_ATOMIC array: only the array's own fields need to be zeroed. */
static const char gc_unset = 0;

static void *gc_alloc_large(gc_thread *self, size_t total, int kind, const void *layout) {
    size_t region = (GC_CHUNK_HEAD + total + GC_GRANULE - 1) & ~(GC_GRANULE - 1);
    if (region < total) gc_out_of_memory();
    GC_LOCK();
    gc_collect_if_due(self);
    gc_chunk *chunk = gc_take_spare(region);
    if (chunk != NULL) {
        /* No one else knows the region now, so other threads need not wait for this. */
        GC_UNLOCK();
        memset(chunk, 0,
               layout == &gc_unset ? GC_CHUNK_HEAD + sizeof(gc_header) + sizeof(lynx_array) : region);
        GC_LOCK();
    } else {
        /* Fresh memory from the system is zeroed already. */
        chunk = (gc_chunk *)gc_os_alloc(region);
        if (chunk == NULL) gc_out_of_memory();
        gc_heap += region;
        if (gc_heap > gc_heap_peak) gc_heap_peak = gc_heap;
    }
    chunk->cells = (char *)chunk + GC_CHUNK_HEAD;
    chunk->end = (char *)chunk + region;
    chunk->cell = region;
    chunk->large = 1;
    chunk->next = gc_large;
    gc_large = chunk;
    gc_map_set((char *)chunk, region, chunk);
    gc_allocated += region;
    gc_large_allocated += region;
    void *object = gc_init_cell((gc_header *)chunk->cells, 0, kind, layout);
    GC_UNLOCK();
    return object;
}

/* The free cells of a class for this thread, at least one. */
static gc_header *gc_refill(gc_thread *self, unsigned cls) {
    gc_chunk *chunk = self->current[cls];
    while (chunk == NULL || chunk->free == NULL) {
        GC_LOCK();
        /* A used-up block waits for the next collection. */
        if (chunk != NULL) chunk->owned = 0;
        self->current[cls] = NULL;
        gc_collect_if_due(self);
        chunk = gc_take_block(cls);
        self->current[cls] = chunk;
        GC_UNLOCK();
        if (chunk->unswept) {
            uint64_t start = gc_profile ? gc_now() : 0, paused = gc_pause_total;
            gc_sweep_block(chunk);
            if (gc_profile) {
                uint64_t took = gc_now() - start, pauses = gc_pause_total - paused;
                self->sweep_time += took > pauses ? took - pauses : 0;
            }
        }
    }
    gc_header *cells = chunk->free;
    chunk->free = NULL;
    return cells;
}

/* A cell from the thread's list, or NULL. */
static inline void *gc_alloc_fast(unsigned cls, int kind, const void *layout) {
    gc_header *header = lynx_gc_cells[cls];
    if (header == NULL) return NULL;
    lynx_gc_cells[cls] = *(gc_header **)(header + 1);
    return gc_init_cell(header, gc_class_size[cls] - sizeof(gc_header), kind, layout);
}

static GC_NOINLINE void *gc_alloc_slow(size_t size, int kind, const void *layout) {
    gc_thread *self = gc_self;
    if (self == NULL) lynx_fatal("Internal error: memory allocated on a thread the collector does not know");
    /* Slow allocations are uneven: while profiling, each is timed, without the collections
     * and the sweeping in it. */
    uint64_t start = gc_profile ? gc_now() : 0;
    uint64_t apart = gc_pause_total + self->sweep_time;
    size_t total = size + sizeof(gc_header);
    if (gc_stress > 0 && --self->countdown <= 0) {
        GC_LOCK();
        gc_collect_if_due(self);
        GC_UNLOCK();
    }
    void *object;
    if (total > GC_SMALL_MAX) {
        object = gc_alloc_large(self, total, kind, layout);
    } else {
        unsigned cls = gc_class_of[(total + 15) >> 4];
        lynx_gc_cells[cls] = gc_refill(self, cls);
        object = gc_alloc_fast(cls, kind, layout);
        if (gc_stress > 0) {
            /* Every allocation comes here, to be counted. */
            self->current[cls]->free = lynx_gc_cells[cls];
            lynx_gc_cells[cls] = NULL;
        }
    }
    if (gc_profile) {
        uint64_t took = gc_now() - start;
        apart = gc_pause_total + self->sweep_time - apart;
        self->slow_time += took > apart ? took - apart : 0;
    }
    return object;
}

/* `size` zeroed bytes of a kind; `layout` is an object's class or an array's layout. */
static inline void *gc_alloc(size_t size, int kind, const void *layout) {
    size_t total = size + sizeof(gc_header);
    void *object = total <= GC_SMALL_MAX ? gc_alloc_fast(gc_class_of[(total + 15) >> 4], kind, layout)
                                         : NULL;
    return object != NULL ? object : gc_alloc_slow(size, kind, layout);
}

void lynx_gc_remember(void *object) {
    gc_header *header = (gc_header *)object - 1;
    gc_thread *self = gc_self;
    if (self->remembered_count == GC_REMEMBER_BUFFER) {
        GC_LOCK();
        /* A collection while waiting for the lock has emptied it. */
        for (uint32_t i = 0; i < self->remembered_count; i++) {
            if (self->remembered[i] != NULL) gc_vec_push(&gc_remembered, self->remembered[i]);
            self->remembered[i] = NULL;
        }
        self->remembered_count = 0;
        GC_UNLOCK();
    }
    /* A collection can stop the thread anywhere: the object is in the buffer before its
     * barrier is off, and `remembering` covers a collection between the two. Two threads may
     * both add it, which only scans it twice. */
    self->remembering = header;
    GC_COMPILER_FENCE();
    uint32_t at = self->remembered_count;
    self->remembered[at] = header;
    GC_COMPILER_FENCE();
    self->remembered_count = at + 1;
    GC_COMPILER_FENCE();
    header->barrier = 0;
    GC_COMPILER_FENCE();
    self->remembering = NULL;
}

void lynx_gc_add_roots(void *start, int64_t size) {
    GC_LOCK();
    gc_vec_push(&gc_roots, start);
    gc_vec_push(&gc_roots, (void *)(uintptr_t)size);
    GC_UNLOCK();
}

/* `bottom`: an address in the outermost frame that holds Lynx values. */
static void gc_register_thread(void *bottom) {
    gc_thread *t = (gc_thread *)calloc(1, sizeof(gc_thread));
    if (t == NULL) gc_out_of_memory();
    t->bottom = (char *)bottom;
    t->countdown = gc_stress;
#if defined(_WIN32)
    if (!DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &t->handle,
                         0, FALSE, DUPLICATE_SAME_ACCESS)) {
        lynx_fatal("Fatal error: cannot register a thread");
    }
#else
    t->id = pthread_self();
#endif
    /* Before it is listed: a collection may stop it right away. */
    gc_self = t;
    GC_LOCK();
    t->next = gc_threads;
    gc_threads = t;
    GC_UNLOCK();
}

/* With the lock held. Threads allocate at the same time, so the one that spent the most
 * stands for them all: the parts then add up to the time that passed. */
static void gc_count_alloc_time(const gc_thread *t) {
    uint64_t time = t->slow_time + (uint64_t)((double)t->cells * gc_cell_time);
    if (time > gc_alloc_time) gc_alloc_time = time;
    if (t->sweep_time > gc_sweep_time) gc_sweep_time = t->sweep_time;
}

static void gc_unregister_thread(void) {
    gc_thread *t = gc_self;
    if (t == NULL) return;
    GC_LOCK();
    for (gc_thread **link = &gc_threads; *link != NULL; link = &(*link)->next) {
        if (*link == t) {
            *link = t->next;
            break;
        }
    }
    for (uint32_t i = 0; i < t->remembered_count; i++) {
        if (t->remembered[i] != NULL) gc_vec_push(&gc_remembered, t->remembered[i]);
    }
    if (gc_profile) gc_count_alloc_time(t);
    for (int c = 0; c < GC_CLASSES; c++) {
        if (t->current[c] != NULL) t->current[c]->owned = 0;
        lynx_gc_cells[c] = NULL;
    }
    GC_UNLOCK();
    gc_self = NULL;
#if defined(_WIN32)
    CloseHandle(t->handle);
#endif
    free(t);
}

static void gc_thread_state(void *state, size_t size) {
    gc_thread *t = gc_self;
    if (t == NULL) return;
    t->state_size = size;
    t->state = state;
}

static void gc_print_stats(void) {
    size_t blocks = 0, large = 0;
    GC_LOCK();
    for (gc_chunk *chunk = gc_blocks; chunk != NULL; chunk = chunk->all) blocks++;
    for (gc_chunk *chunk = gc_large; chunk != NULL; chunk = chunk->next) large++;
    GC_UNLOCK();
    fprintf(stderr,
            "lynx gc: %llu minor and %llu full collections, %.3f ms paused (longest %.3f ms, "
            "%.3f ms marking, %.3f ms finishing), "
            "heap peak %.1f MiB, now %zu blocks and %zu large objects, %.1f MiB live\n",
            (unsigned long long)gc_counts[0], (unsigned long long)gc_counts[1],
            (double)gc_pause_total / 1e6, (double)gc_pause_max / 1e6,
            (double)gc_mark_total / 1e6, (double)gc_sweep_total / 1e6,
            (double)gc_heap_peak / (1024.0 * 1024.0), blocks, large, (double)gc_old / (1024.0 * 1024.0));
}

/* One line of nanoseconds, which xtask/src/bench.rs reads. */
static void gc_print_profile(void) {
    GC_LOCK();
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) gc_count_alloc_time(t);
    fprintf(stderr, "lynx gc profile: total %llu alloc %llu mark %llu sweep %llu\n",
            (unsigned long long)(gc_now() - gc_start_time), (unsigned long long)gc_alloc_time,
            (unsigned long long)gc_mark_total,
            (unsigned long long)(gc_sweep_total + gc_sweep_time));
    GC_UNLOCK();
}

/* One fast allocation is too short to time, so whole blocks of them are, for the profile. */
static void gc_calibrate(void) {
    static const lynx_class klass = {{NULL, 0}, NULL, NULL, NULL, 0, 0, NULL};
    const size_t size = 32 - sizeof(gc_header);
    gc_cell_time = 1e9;
    for (int i = 0; i < 20; i++) {
        gc_alloc(size, GC_OBJECT, &klass);
        unsigned cls = gc_class_of[32 >> 4];
        uint32_t count = 0;
        uint64_t start = gc_now();
        while (gc_alloc_fast(cls, GC_OBJECT, &klass) != NULL) count++;
        double time = (double)(gc_now() - start) / count;
        if (time < gc_cell_time) gc_cell_time = time;
    }
    gc_self->cells = gc_self->slow_time = gc_self->sweep_time = 0;
    gc_start_time = gc_now();
}

static void gc_init(void *bottom) {
    for (size_t size = 0, c = 0; size <= GC_SMALL_MAX / 16; size++) {
        while (gc_class_size[c] < size * 16) c++;
        gc_class_of[size] = (uint8_t)c;
    }
    const char *stress = getenv("LYNX_GC_STRESS");
    if (stress != NULL) gc_stress = atoi(stress) > 0 ? atoi(stress) : 0;
    const char *verify = getenv("LYNX_GC_VERIFY");
    gc_verify = verify != NULL && strcmp(verify, "0") != 0;
    const char *stats = getenv("LYNX_GC_STATS");
    if (stats != NULL && strcmp(stats, "0") != 0) atexit(gc_print_stats);
    const char *profile = getenv("LYNX_GC_PROFILE");
    if (profile != NULL && strcmp(profile, "0") != 0 && gc_stress == 0) {
        gc_profile = true;
        atexit(gc_print_profile);
    }
#if !defined(_WIN32)
    struct sigaction action;
    memset(&action, 0, sizeof action);
    sigemptyset(&action.sa_mask);
    /* The restart signal waits until the handler suspends. */
    sigaddset(&action.sa_mask, GC_SIG_RESTART);
    action.sa_flags = SA_RESTART;
    action.sa_handler = gc_suspend_handler;
    sigaction(GC_SIG_SUSPEND, &action, NULL);
    sigemptyset(&action.sa_mask);
    action.sa_handler = gc_restart_handler;
    sigaction(GC_SIG_RESTART, &action, NULL);
#endif
    gc_register_thread(bottom);
    if (gc_profile) gc_calibrate();
}

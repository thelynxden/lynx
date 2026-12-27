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
 * - Generations by sticky mark bits: an object that survives a collection stays marked and
 *   is old. A minor collection marks from the roots, the remembered set (old objects a
 *   pointer was stored into: the compiler's write barrier calls lynx_gc_remember first),
 *   and the old runtime objects (the runtime stores pointers without a barrier), then frees
 *   the unmarked cells of the blocks that handed out cells since the last collection. A full
 *   collection clears every mark first.
 * - Roots: each thread's stack and registers and its runtime state, scanned
 *   conservatively, and the regions given to lynx_gc_add_roots (the program's globals, the
 *   runtime's list of starting threads).
 * - The collecting thread holds the heap lock and stops the others wherever they are
 *   (SuspendThread on Windows, a signal elsewhere), so compiled code needs no safepoints.
 *   A thread stopped in the middle of an allocation is safe: it allocates from blocks only
 *   it uses, which are not swept while it does. While the world is stopped, memory comes
 *   only from the operating system: a stopped thread may hold malloc's lock.
 *
 * LYNX_GC_STATS=1 prints the collections and their pauses at exit; LYNX_GC_STRESS=N
 * collects every N allocations; LYNX_GC_VERIFY=1 checks after every minor collection that
 * a full trace finds no live object it left unmarked.
 */

#include <setjmp.h>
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
/* Collections: a minor one after this many bytes (or a quarter of the live ones), a full
 * one when the live bytes pass twice what the last full one left, or this. */
#define GC_MIN_YOUNG ((size_t)8 << 20)
#define GC_MIN_FULL ((size_t)32 << 20)
/* Empty blocks kept for reuse after a full collection; the rest go back to the system. */
#define GC_RESERVE 32
/* Freed regions of large objects kept for reuse, in bytes: a growing array asks for the
 * same sizes again and again, and the system's fresh pages cost far more than zeroing. */
#define GC_LARGE_RESERVE ((size_t)16 << 20)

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
    gc_header *free;
    uint32_t free_count;
    uint32_t live;
    uint8_t cls;
    uint8_t large;
    /* A thread allocates from it: not swept. */
    uint8_t owned;
    /* It handed out cells since the last collection. */
    uint8_t dirty;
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
    int32_t stress;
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
static gc_chunk *gc_available[GC_CLASSES];
static gc_chunk *gc_blocks;
static gc_chunk *gc_large;
/* Root regions: start, then size. */
static gc_vec gc_roots;
static gc_vec gc_remembered;
/* Old runtime (conservative) objects, scanned by every minor collection. */
static gc_vec gc_runtime_old;
static gc_vec gc_stack;
static size_t gc_allocated;
static size_t gc_heap;
static size_t gc_heap_peak;
static size_t gc_old;
static size_t gc_full_at = GC_MIN_FULL;
static int32_t gc_stress;
static bool gc_verify;
static bool gc_verifying;
static uint64_t gc_counts[2], gc_pause_total, gc_pause_max;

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

/* Zeroed memory aligned to a granule; `size` is a multiple of one. */
static void *gc_os_alloc(size_t size) {
#if defined(_WIN32)
    /* VirtualAlloc's allocation granularity is 64 KiB. */
    return VirtualAlloc(NULL, size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
#else
    size_t extra = size + GC_GRANULE;
    char *memory = (char *)mmap(NULL, extra, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (memory == (char *)MAP_FAILED) return NULL;
    uintptr_t aligned = ((uintptr_t)memory + GC_GRANULE - 1) & ~(uintptr_t)(GC_GRANULE - 1);
    size_t head = aligned - (uintptr_t)memory;
    if (head > 0) munmap(memory, head);
    if (extra - head - size > 0) munmap((char *)aligned + size, extra - head - size);
    return (void *)aligned;
#endif
}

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
        size_t index = (pointer - (uintptr_t)chunk->cells) / chunk->cell;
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

static void gc_visit(void *pointer) {
    gc_header *header = gc_find((uintptr_t)pointer, NULL);
    if (header == NULL) return;
    if (gc_verifying) {
        if (header->verify) return;
        header->verify = 1;
        if (!header->mark) gc_lost(header);
    } else {
        if (header->mark) return;
        header->mark = 1;
        if (header->kind == GC_ATOMIC) return;
        header->barrier = 1;
        if (header->kind == GC_CONSERVATIVE) gc_vec_push(&gc_runtime_old, header);
    }
    if (header->kind != GC_ATOMIC) gc_vec_push(&gc_stack, header);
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
    while (gc_stack.count > 0) gc_scan((gc_header *)gc_stack.items[--gc_stack.count]);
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

static void gc_sweep(bool full) {
    size_t live = 0;
    size_t reserve = 0;
    if (full) {
        for (int c = 0; c < GC_CLASSES; c++) gc_available[c] = NULL;
    }
    for (gc_chunk **link = &gc_blocks; *link != NULL;) {
        gc_chunk *chunk = *link;
        if (chunk->owned) {
            live += (size_t)(chunk->end - chunk->cells);
            link = &chunk->all;
            continue;
        }
        if (!full && !chunk->dirty) {
            live += (size_t)chunk->live * chunk->cell;
            link = &chunk->all;
            continue;
        }
        gc_header *free = NULL;
        uint32_t free_count = 0, alive = 0;
        for (char *at = chunk->end - chunk->cell; at >= chunk->cells; at -= chunk->cell) {
            gc_header *header = (gc_header *)at;
            if (header->kind != GC_FREE && header->mark) {
                alive++;
                continue;
            }
            header->kind = GC_FREE;
            *(gc_header **)(header + 1) = free;
            free = header;
            free_count++;
        }
        chunk->free = free;
        chunk->free_count = free_count;
        chunk->live = alive;
        chunk->dirty = 0;
        live += (size_t)alive * chunk->cell;
        if (full && alive == 0 && reserve++ >= GC_RESERVE) {
            /* Empty, and enough are kept: back to the system. */
            *link = chunk->all;
            gc_map_set((char *)chunk, GC_GRANULE, NULL);
            gc_heap -= GC_GRANULE;
            gc_os_free(chunk, GC_GRANULE);
            continue;
        }
        if (full) chunk->queued = 0;
        if (free_count > 0 && !chunk->queued) {
            chunk->next = gc_available[chunk->cls];
            gc_available[chunk->cls] = chunk;
            chunk->queued = 1;
        }
        link = &chunk->all;
    }
    /* What nothing reused since the last full collection goes back to the system. */
    while (full && gc_spare != NULL) {
        gc_chunk *chunk = gc_spare;
        gc_spare = chunk->next;
        gc_spare_bytes -= chunk->cell;
        gc_heap -= chunk->cell;
        gc_os_free(chunk, chunk->cell);
    }
    for (gc_chunk **link = &gc_large; *link != NULL;) {
        gc_chunk *chunk = *link;
        if (((gc_header *)chunk->cells)->mark) {
            live += chunk->cell;
            link = &chunk->next;
            continue;
        }
        *link = chunk->next;
        gc_map_set((char *)chunk, chunk->cell, NULL);
        if (chunk->cell <= GC_LARGE_RESERVE - gc_spare_bytes) {
            chunk->next = gc_spare;
            gc_spare = chunk;
            gc_spare_bytes += chunk->cell;
            continue;
        }
        gc_heap -= chunk->cell;
        gc_os_free(chunk, chunk->cell);
    }
    gc_old = live;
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
    if (full) {
        GC_EACH_CELL(chunk, header, {
            header->mark = 0;
            header->barrier = 0;
        })
        gc_remembered.count = 0;
        gc_runtime_old.count = 0;
    }
    gc_scan_roots(!full);
    gc_drain();
    if (!full && gc_verify) gc_check();
    gc_sweep(full);
    /* The remembered objects are still old: the barrier applies to them again. */
    for (size_t i = 0; i < gc_remembered.count; i++) ((gc_header *)gc_remembered.items[i])->barrier = 1;
    gc_remembered.count = 0;
    gc_allocated = 0;
    if (full) gc_full_at = gc_old * 2 > GC_MIN_FULL ? gc_old * 2 : GC_MIN_FULL;
    gc_start_world();
    uint64_t pause = gc_now() - start;
    gc_counts[full]++;
    gc_pause_total += pause;
    if (pause > gc_pause_max) gc_pause_max = pause;
}

static size_t gc_budget(void) { return gc_old / 4 > GC_MIN_YOUNG ? gc_old / 4 : GC_MIN_YOUNG; }

/* A block of class `cls` with free cells, for this thread alone. */
static gc_chunk *gc_take_block(unsigned cls) {
    gc_chunk *chunk = gc_available[cls];
    if (chunk != NULL) {
        gc_available[cls] = chunk->next;
        chunk->queued = 0;
    } else {
        chunk = (gc_chunk *)gc_os_alloc(GC_GRANULE);
        if (chunk == NULL) gc_out_of_memory();
        chunk->cell = gc_class_size[cls];
        chunk->cls = (uint8_t)cls;
        chunk->cells = (char *)chunk + GC_CHUNK_HEAD;
        size_t count = (GC_GRANULE - GC_CHUNK_HEAD) / chunk->cell;
        chunk->end = chunk->cells + count * chunk->cell;
        gc_header *free = NULL;
        for (size_t i = count; i-- > 0;) {
            gc_header *header = (gc_header *)(chunk->cells + i * chunk->cell);
            *(gc_header **)(header + 1) = free;
            free = header;
        }
        chunk->free = free;
        chunk->free_count = (uint32_t)count;
        chunk->all = gc_blocks;
        gc_blocks = chunk;
        gc_map_set((char *)chunk, GC_GRANULE, chunk);
        gc_heap += GC_GRANULE;
        if (gc_heap > gc_heap_peak) gc_heap_peak = gc_heap;
    }
    chunk->owned = 1;
    chunk->dirty = 1;
    gc_allocated += (size_t)chunk->free_count * chunk->cell;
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

static GC_NOINLINE void *gc_alloc_slow(size_t size, int kind, const void *layout) {
    gc_thread *self = gc_self;
    if (self == NULL) lynx_fatal("Internal error: memory allocated on a thread the collector does not know");
    size_t total = size + sizeof(gc_header);
    GC_LOCK();
    bool stressed = gc_stress > 0 && self->stress <= 0;
    if (stressed) {
        self->stress = gc_stress;
        gc_collect((gc_counts[0] + gc_counts[1]) % 4 == 3);
    } else if (gc_allocated >= gc_budget()) {
        gc_collect(gc_old >= gc_full_at);
    }
    void *object;
    if (total <= GC_SMALL_MAX) {
        unsigned cls = gc_class_of[(total + 15) >> 4];
        gc_chunk *chunk = self->current[cls];
        if (chunk == NULL || chunk->free == NULL) {
            /* A used-up block is swept by the next collection. */
            if (chunk != NULL) chunk->owned = 0;
            chunk = gc_take_block(cls);
            self->current[cls] = chunk;
        }
        gc_header *header = chunk->free;
        chunk->free = *(gc_header **)(header + 1);
        object = gc_init_cell(header, chunk->cell - sizeof(gc_header), kind, layout);
    } else {
        size_t region = (GC_CHUNK_HEAD + total + GC_GRANULE - 1) & ~(GC_GRANULE - 1);
        if (region < total) gc_out_of_memory();
        gc_chunk *chunk = gc_take_spare(region);
        if (chunk != NULL) {
            /* No one else knows the region now, so other threads need not wait for this. */
            GC_UNLOCK();
            memset(chunk, 0, region);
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
        object = gc_init_cell((gc_header *)chunk->cells, 0, kind, layout);
    }
    GC_UNLOCK();
    return object;
}

/* `size` zeroed bytes of a kind; `layout` is an object's class or an array's layout. */
static inline void *gc_alloc(size_t size, int kind, const void *layout) {
    gc_thread *self = gc_self;
    size_t total = size + sizeof(gc_header);
    if (self != NULL && total <= GC_SMALL_MAX && (gc_stress == 0 || --self->stress > 0)) {
        gc_chunk *chunk = self->current[gc_class_of[(total + 15) >> 4]];
        if (chunk != NULL && chunk->free != NULL) {
            gc_header *header = chunk->free;
            chunk->free = *(gc_header **)(header + 1);
            return gc_init_cell(header, chunk->cell - sizeof(gc_header), kind, layout);
        }
    }
    return gc_alloc_slow(size, kind, layout);
}

void lynx_gc_remember(void *object) {
    gc_header *header = (gc_header *)object - 1;
    GC_LOCK();
    if (header->barrier) {
        header->barrier = 0;
        gc_vec_push(&gc_remembered, header);
    }
    GC_UNLOCK();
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
    t->stress = gc_stress;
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
    for (int c = 0; c < GC_CLASSES; c++) {
        if (t->current[c] != NULL) t->current[c]->owned = 0;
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
            "lynx gc: %llu minor and %llu full collections, %.3f ms paused (longest %.3f ms), "
            "heap peak %.1f MiB, now %zu blocks and %zu large objects, %.1f MiB live\n",
            (unsigned long long)gc_counts[0], (unsigned long long)gc_counts[1],
            (double)gc_pause_total / 1e6, (double)gc_pause_max / 1e6,
            (double)gc_heap_peak / (1024.0 * 1024.0), blocks, large, (double)gc_old / (1024.0 * 1024.0));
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
}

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
 *   pointer was stored into: the compiler's write barrier calls lynx_gc_store first), and
 *   the old runtime objects (the runtime stores pointers without a barrier). A mark is the
 *   number of the cycle or full collection it belongs to (gc_epoch), so the next one clears
 *   every mark by starting a new number.
 * - Old objects that died are found by a cycle, whose marking runs in background threads
 *   while the program does. An old object is white until the cycle reaches it (gc_white),
 *   then it has the cycle's number (gc_target). The background looks only at old objects;
 *   minor collections go on, and give new objects that survive the cycle's number. The
 *   program may meanwhile store a white object's only pointer into an object that is
 *   already marked. That is safe because the store remembered this object: every pause scans
 *   the remembered objects, the stacks and the registers again, and marks the white objects
 *   they point to. A cycle ends in a pause that finds nothing more to mark. LYNX_GC_VERIFY
 *   checks it with a full trace.
 * - The background works on nothing while the world is stopped (gc_park).
 * - A collection only marks and counts. The thread that next allocates from a block frees
 *   its unmarked cells (gc_sweep_block), and blocks without a marked cell are reused or
 *   given back to the system without looking at their cells. After a cycle, the background
 *   sweeps every block.
 * - While little of the heap needs tracing, every collection is a full pause: it costs no more than
 *   a minor one, and frees old objects that died, with the large arrays they refer to.
 * - Roots: each thread's stack and registers and its runtime state, scanned
 *   conservatively, and the regions given to lynx_gc_add_roots (the program's globals, the
 *   runtime's list of starting threads).
 * - The collecting thread holds the heap lock and stops the others wherever they are
 *   (SuspendThread on Windows, thread_suspend on macOS, a signal on Linux), so compiled
 *   code needs no safepoints.
 *   A thread stopped in the middle of an allocation is safe: it allocates from blocks only
 *   it uses, which are not swept while it does. While the world is stopped, memory comes
 *   only from the operating system: a stopped thread may hold malloc's lock.
 *
 * LYNX_GC_THREADS=N marks with N threads at most, and LYNX_GC_CONCURRENT=0 without cycles;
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
#if defined(__APPLE__)
#include <mach/mach.h>
#endif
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
typedef enum { GC_MINOR, GC_START, GC_END, GC_FULL } gc_kind;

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
#define GC_LEAST_YOUNG ((size_t)2 << 20)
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
/* Old objects a thread remembers before it takes the lock to hand them over, and how many in
 * all start a collection, as a pause scans every one again: from the first number to the
 * second, more while a program changes so many that pauses would take much of its time. */
#define GC_REMEMBER_BUFFER 256
#define GC_REMEMBER_LEAST ((size_t)32 << 10)
#define GC_REMEMBER_MOST ((size_t)256 << 10)
/* Objects whose headers are being fetched into the cache while others are marked. */
#define GC_PREFETCH 16
/* Objects in a packet, which is 4 KiB, and array elements that are scanned in one go. */
#define GC_PACKET 510
#define GC_SLICE 512
/* No object's mark. */
#define GC_NO_EPOCH 255
/* Nanoseconds a pause should stay below; the same with less than GC_SMALL_HEAP live, where
 * collecting more often costs more than it gains; and of marking after which more threads
 * help. In shorter pauses, helpers do more harm than good: they move objects into other
 * cores' caches, from where the program has to fetch them back. */
#define GC_PAUSE_GOAL 1500000
#define GC_SMALL_PAUSE_GOAL 20000000
#define GC_SMALL_HEAP ((size_t)64 << 20)
#define GC_HELP_AFTER 3000000
#define GC_MAX_THREADS 16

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
    /* It handed out cells since the last full collection. */
    uint8_t recent;
    /* gc_epoch when a collection last looked at it. */
    uint8_t swept;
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
#if defined(__APPLE__)
#if defined(__aarch64__)
typedef arm_thread_state64_t gc_registers;
#define GC_REGISTERS ARM_THREAD_STATE64
#define GC_REGISTERS_COUNT ARM_THREAD_STATE64_COUNT
#define GC_STACK_POINTER(registers) arm_thread_state64_get_sp(registers)
#else
typedef x86_thread_state64_t gc_registers;
#define GC_REGISTERS x86_THREAD_STATE64
#define GC_REGISTERS_COUNT x86_THREAD_STATE64_COUNT
#define GC_STACK_POINTER(registers) (registers).__rsp
#endif
/* What a function may use below its stack pointer. */
#define GC_RED_ZONE 128
#endif

/* Stopped threads' registers are copied, instead of being on their stacks. */
#if defined(_WIN32) || defined(__APPLE__)
#define GC_CONTEXT 1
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
#elif defined(__APPLE__)
    thread_act_t port;
    gc_registers context;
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
#define GC_TRY_LOCK() (TryAcquireSRWLockExclusive(&gc_lock) != 0)
#define GC_UNLOCK() ReleaseSRWLockExclusive(&gc_lock)
#else
static pthread_mutex_t gc_lock = PTHREAD_MUTEX_INITIALIZER;
#define GC_LOCK() pthread_mutex_lock(&gc_lock)
#define GC_TRY_LOCK() (pthread_mutex_trylock(&gc_lock) == 0)
#define GC_UNLOCK() pthread_mutex_unlock(&gc_lock)
#endif

/* For the threads that mark. A thread of the program takes it only with the heap lock held,
 * so none is ever stopped with it. */
#if defined(_WIN32)
static SRWLOCK gc_work_lock = SRWLOCK_INIT;
static CONDITION_VARIABLE gc_work_ready = CONDITION_VARIABLE_INIT;
#define GC_WORK_LOCK() AcquireSRWLockExclusive(&gc_work_lock)
#define GC_WORK_UNLOCK() ReleaseSRWLockExclusive(&gc_work_lock)
#define GC_WORK_WAIT() SleepConditionVariableSRW(&gc_work_ready, &gc_work_lock, INFINITE, 0)
#define GC_WORK_WAKE() WakeAllConditionVariable(&gc_work_ready)
#define GC_RELAX() SwitchToThread()
#else
static pthread_mutex_t gc_work_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t gc_work_ready = PTHREAD_COND_INITIALIZER;
#define GC_WORK_LOCK() pthread_mutex_lock(&gc_work_lock)
#define GC_WORK_UNLOCK() pthread_mutex_unlock(&gc_work_lock)
#define GC_WORK_WAIT() pthread_cond_wait(&gc_work_ready, &gc_work_lock)
#define GC_WORK_WAKE() pthread_cond_broadcast(&gc_work_ready)
#define GC_RELAX() sched_yield()
#endif

/* Shared variables read without a lock, and pointers to memory another thread set up. */
#define GC_READ(type, at) (*(volatile type *)&(at))
#if defined(_MSC_VER) && !defined(__clang__)
#define GC_LOAD(type, at) ((type)InterlockedCompareExchangePointerNoFence((PVOID volatile *)(at), NULL, NULL))
#define GC_STORE(at, value) InterlockedExchangePointer((PVOID volatile *)(at), value)
#else
#define GC_LOAD(type, at) ((type)__atomic_load_n(at, __ATOMIC_ACQUIRE))
#define GC_STORE(at, value) __atomic_store_n(at, value, __ATOMIC_RELEASE)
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
/* Blocks that handed out cells since the last collection. */
static gc_vec gc_dirty;
/* Large objects: old ones, and those allocated since the last collection. */
static gc_chunk *gc_large;
static gc_chunk *gc_large_new;
static gc_chunk *gc_large_dead;
/* What the background has yet to sweep after a cycle, and the block it is at. */
static gc_chunk *gc_blocks_pending;
static gc_chunk *gc_large_pending;
static gc_chunk *gc_block_sweeping;
/* Root regions: start, then size. */
static gc_vec gc_roots;
static gc_vec gc_remembered;
/* Blocks given back to the system, whose addresses are still reserved. */
static gc_vec gc_free_blocks;
static char *gc_arena, *gc_arena_end;
/* Old runtime (conservative) objects, scanned by every minor collection. */
static gc_vec gc_runtime_old;
/* Those the running cycle has reached: the old ones once it ends. */
static gc_vec gc_runtime_next;
static gc_vec gc_check_stack;
static size_t gc_allocated, gc_large_allocated;
/* Marked bytes, without large objects that hold no pointers. */
static size_t gc_traced;
static size_t gc_heap;
static size_t gc_heap_peak;
/* Marked bytes: what the last collection left. */
static size_t gc_old;
static size_t gc_young = GC_MIN_YOUNG;
static size_t gc_remember_limit = GC_REMEMBER_LEAST;
/* When the last pause ended, and how long it was. */
static uint64_t gc_paused_at, gc_paused_for;
/* The same as gc_old and gc_traced, counted by the running cycle; and what the running
 * pause found among the new objects. */
static size_t gc_next_old, gc_next_traced, gc_survived;
/* The number of old objects' marks, the one that marking gives, which is the next while a
 * cycle or a full pause runs, and the one of old objects that it has not reached. */
static uint8_t gc_epoch = 1, gc_target = 1, gc_white = GC_NO_EPOCH;
static uint8_t gc_check_lost = GC_NO_EPOCH;
static enum { GC_IDLE, GC_MARKING, GC_SWEEPING } gc_state;
/* Pauses that tried to end the cycle and found too much to mark. */
static int gc_tries;
static size_t gc_full_at = GC_MIN_FULL;
static int32_t gc_stress;
static bool gc_verify;
static bool gc_concurrent = true;
/* Background threads: how many run, are wanted for pauses, and mark between pauses. */
static int gc_helpers, gc_threads_wanted, gc_threads_marking = 1;
static bool gc_background;
/* Under the work lock: background work has to stop, how many threads do some, and how many
 * of those that mark between pauses wait for some. */
static bool gc_parking;
static int gc_running, gc_sleeping;
/* A pause's marking that others may join: its number, who joined, and who has nothing left. */
static int gc_job, gc_joined, gc_idle;
static bool gc_open, gc_drain_stop;
static uint64_t gc_deadline;
static void gc_start_workers(int count);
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
            GC_STORE(&gc_map[at >> 32], leaf);
        }
        GC_STORE(&leaf[(at >> GC_GRANULE_SHIFT) & 0xFFFF], chunk);
    }
}

/* The live object `pointer` points into, if any. */
static gc_header *gc_find(uintptr_t pointer, gc_chunk **chunk_out) {
    if ((pointer >> 48) != 0) return NULL;
    gc_chunk **leaf = GC_LOAD(gc_chunk **, &gc_map[pointer >> 32]);
    if (leaf == NULL) return NULL;
    gc_chunk *chunk = GC_LOAD(gc_chunk *, &leaf[(pointer >> GC_GRANULE_SHIFT) & 0xFFFF]);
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

static void gc_start_world(void);

LYNX_NORETURN static void gc_lost(gc_header *header) {
    /* A stopped thread may hold a lock that printing takes. */
    gc_start_world();
    fprintf(stderr,
            "lynx gc: a collection left a live object unmarked (kind %d, mark %d, epoch %d, target "
            "%d); a pointer was stored without the write barrier\n",
            header->kind, header->mark, gc_epoch, gc_target);
    fflush(stderr);
    abort();
}

#if defined(_MSC_VER) && !defined(__clang__)
#if defined(_M_ARM64)
#define GC_FETCH(address) __prefetch(address)
#else
#define GC_FETCH(address) _mm_prefetch((const char *)(address), _MM_HINT_T0)
#endif
#define GC_SWAP_BYTE(at, value) ((uint8_t)_InterlockedExchange8((volatile char *)(at), (char)(value)))
#define GC_COUNT_UP(at) (*(volatile uint16_t *)(at) = (uint16_t)(*(volatile uint16_t *)(at) + 1))
#else
#define GC_FETCH(address) __builtin_prefetch(address)
#define GC_SWAP_BYTE(at, value) __atomic_exchange_n(at, value, __ATOMIC_RELAXED)
#define GC_COUNT_UP(at) \
    __atomic_store_n(at, (uint16_t)(__atomic_load_n(at, __ATOMIC_RELAXED) + 1), __ATOMIC_RELAXED)
#endif
/* GC_COUNT_UP counts the marks in a block, and may miss some when threads count at the same
 * time, which is much faster than never missing one. It never leaves 0, so a block with a
 * live object is not taken for an empty one, and one that is full may at worst be offered to
 * a thread, which finds nothing free in it. */

/*
 * Marking. Objects to scan travel in packets: each thread that marks fills one of its own
 * and hands over full ones through a pool. An item is a header's address; for a slice of a
 * long array, the slice's number is in the 16 bits above it.
 */
typedef struct gc_packet {
    struct gc_packet *next;
    size_t count;
    uintptr_t items[GC_PACKET];
} gc_packet;

typedef struct gc_pool {
    gc_packet *first;
    size_t count;
} gc_pool;

typedef struct gc_worker {
    /* Where `out` goes when it is full, and what comes next when it is empty. */
    gc_pool *pool;
    gc_packet *out;
    /* Old objects a pause found for the background cycle. */
    gc_packet *grey;
    /* Pointers wait here while their cells come into the cache. */
    uintptr_t waiting[GC_PREFETCH];
    uint32_t waiting_at;
    /* Marks new objects: only in a pause. */
    bool young;
    /* Marks old objects of the running cycle; `defer` leaves them to the background. */
    bool shade;
    bool defer;
    /* Several threads mark at the same time. */
    bool shared;
    /* Bytes marked: new objects, those of them that count as traced, and old ones. */
    size_t promoted, promoted_traced;
    size_t shaded, shaded_traced;
    int id;
} gc_worker;

/* This pause's work, and the background cycle's. */
static gc_pool gc_now_pool, gc_cycle_pool;
static gc_packet *gc_packets;
/* The thread that stopped the world marks with this one. */
static gc_worker gc_pauser;

/* An empty packet. With the work lock held. */
static gc_packet *gc_packet_new(void) {
    if (gc_packets == NULL) {
        /* Not malloc: a stopped thread may hold its lock. */
        char *memory = (char *)gc_os_alloc(GC_GRANULE);
        if (memory == NULL) gc_out_of_memory();
        for (size_t at = 0; at + sizeof(gc_packet) <= GC_GRANULE; at += sizeof(gc_packet)) {
            gc_packet *packet = (gc_packet *)(memory + at);
            packet->next = gc_packets;
            gc_packets = packet;
        }
    }
    gc_packet *packet = gc_packets;
    gc_packets = packet->next;
    packet->count = 0;
    return packet;
}

/* Hands a packet over, if it has anything. */
static void gc_publish(gc_pool *pool, gc_packet **from) {
    gc_packet *packet = *from;
    if (packet == NULL || packet->count == 0) return;
    GC_WORK_LOCK();
    packet->next = pool->first;
    pool->first = packet;
    pool->count++;
    *from = NULL;
    /* During a pause, threads are woken when there is much to share, or when it ends. */
    bool wake = gc_sleeping > 0 && pool == &gc_cycle_pool && !gc_parking;
    GC_WORK_UNLOCK();
    if (wake) GC_WORK_WAKE();
}

static void gc_push_to(gc_pool *pool, gc_packet **to, uintptr_t item) {
    if (*to != NULL && (*to)->count == GC_PACKET) gc_publish(pool, to);
    if (*to == NULL) {
        GC_WORK_LOCK();
        *to = gc_packet_new();
        GC_WORK_UNLOCK();
    }
    (*to)->items[(*to)->count++] = item;
}

/* Another packet to work on, when the worker's own is empty. */
static bool gc_take_packet(gc_worker *w) {
    GC_WORK_LOCK();
    gc_packet *packet = w->pool->first;
    if (packet != NULL) {
        w->pool->first = packet->next;
        w->pool->count--;
        if (w->out != NULL) {
            w->out->next = gc_packets;
            gc_packets = w->out;
        }
        w->out = packet;
    }
    GC_WORK_UNLOCK();
    return packet != NULL;
}

/* An old runtime object: every pause scans it, as the runtime stores without a barrier. */
static void gc_keep_runtime(gc_header *header, bool also_old) {
    GC_WORK_LOCK();
    if (also_old) gc_vec_push(&gc_runtime_old, header);
    if (gc_state == GC_MARKING) gc_vec_push(&gc_runtime_next, header);
    GC_WORK_UNLOCK();
}

static void gc_mark(gc_worker *w, gc_header *header, gc_chunk *chunk) {
    uint8_t mark = *(volatile uint8_t *)&header->mark;
    uint8_t target = gc_target;
    if (mark == target) return;
    bool traced = !chunk->large || header->kind != GC_ATOMIC;
    if (mark == gc_white) {
        /* Old, and not reached yet by the cycle or the full collection that runs. */
        if (!w->shade) return;
        if (w->shared) {
            if (GC_SWAP_BYTE(&header->mark, target) == target) return;
        } else {
            header->mark = target;
        }
        w->shaded += chunk->cell;
        if (traced) w->shaded_traced += chunk->cell;
        /* A full pause counts every block's marks again; after a cycle, the sweep does. */
        if (gc_state != GC_MARKING) {
            if (w->shared) GC_COUNT_UP(&chunk->marked);
            else chunk->marked++;
        }
        if (header->kind == GC_ATOMIC) return;
        if (header->kind == GC_CONSERVATIVE) gc_keep_runtime(header, gc_state != GC_MARKING);
        if (w->defer) gc_push_to(&gc_cycle_pool, &w->grey, (uintptr_t)header);
        else gc_push_to(w->pool, &w->out, (uintptr_t)header);
        return;
    }
    /* Any other number is of an old object that died, and an unmarked cell of a block that
     * is not swept yet is dead too: a stale value on a stack may point to either. */
    if (mark != 0 || !w->young || chunk->unswept) return;
    if (w->shared) {
        if (GC_SWAP_BYTE(&header->mark, target) == target) return;
        GC_COUNT_UP(&chunk->marked);
    } else {
        header->mark = target;
        chunk->marked++;
    }
    w->promoted += chunk->cell;
    if (traced) w->promoted_traced += chunk->cell;
    if (header->kind == GC_ATOMIC) return;
    header->barrier = 1;
    if (header->kind == GC_CONSERVATIVE) gc_keep_runtime(header, true);
    gc_push_to(w->pool, &w->out, (uintptr_t)header);
}

static void gc_visit_now(gc_worker *w, uintptr_t pointer) {
    gc_chunk *chunk;
    gc_header *header = gc_find(pointer, &chunk);
    if (header != NULL) gc_mark(w, header, chunk);
}

static inline void gc_visit(gc_worker *w, void *pointer) {
    uintptr_t at = (uintptr_t)pointer;
    if (at < GC_GRANULE || (at >> 48) != 0) return;
    gc_chunk **leaf = GC_LOAD(gc_chunk **, &gc_map[at >> 32]);
    if (leaf == NULL) return;
    gc_chunk *chunk = GC_LOAD(gc_chunk *, &leaf[(at >> GC_GRANULE_SHIFT) & 0xFFFF]);
    if (chunk == NULL) return;
    if (chunk->large) {
        gc_visit_now(w, at);
        return;
    }
    /* Most pointers are to the start of an object, right after its header. */
    GC_FETCH((const void *)(at - sizeof(gc_header)));
    uint32_t slot = w->waiting_at++ % GC_PREFETCH;
    uintptr_t ready = w->waiting[slot];
    w->waiting[slot] = at;
    if (ready != 0) gc_visit_now(w, ready);
}

static void gc_flush(gc_worker *w) {
    for (int i = 0; i < GC_PREFETCH; i++) {
        uintptr_t ready = w->waiting[i];
        w->waiting[i] = 0;
        if (ready != 0) gc_visit_now(w, ready);
    }
}

static void gc_scan_range(gc_worker *w, const char *from, const char *to) {
    uintptr_t at = ((uintptr_t)from + sizeof(void *) - 1) & ~(uintptr_t)(sizeof(void *) - 1);
    for (; at + sizeof(void *) <= (uintptr_t)to; at += sizeof(void *)) {
        gc_visit(w, *(void *const *)at);
    }
}

/* The program may store into an old object while the background scans it. It reads either
 * value: the store remembered the object, so the next pause scans it again. */
static inline void gc_visit_field(gc_worker *w, const char *field) {
    gc_visit(w, *(void *const volatile *)field);
}

static void gc_scan(gc_worker *w, uintptr_t item) {
    uint64_t slice = (uint64_t)item >> 48;
    gc_header *header = (gc_header *)(item & (((uintptr_t)1 << 48) - 1));
    const char *object = (const char *)(header + 1);
    switch (header->kind) {
    case GC_CONSERVATIVE: {
        /* What looks like a pointer in it may point anywhere, also into a block that is
         * being set up: only pauses scan it. */
        if (!w->young) break;
        gc_chunk *chunk = NULL;
        gc_find((uintptr_t)header, &chunk);
        gc_scan_range(w, object, chunk->large ? chunk->end : (char *)header + chunk->cell);
        break;
    }
    case GC_OBJECT: {
        const lynx_class *klass = ((const lynx_object *)object)->klass;
        if (klass == NULL || klass->layout == NULL) break;
        const lynx_layout *layout = klass->layout;
        for (int32_t i = 0; i < layout->count; i++) gc_visit_field(w, object + layout->offsets[i]);
        break;
    }
    case GC_ARRAY: {
        const lynx_array *array = (const lynx_array *)object;
        const lynx_layout *layout = array->layout;
        if (layout == NULL) break;
        /* In slices, so that threads can share a long array, and stop in the middle. */
        int64_t length = array->length, step = (length >> 16) + 1;
        if (step < GC_SLICE) step = GC_SLICE;
        int64_t from = (int64_t)slice * step, to = from + step;
        if (to < length) {
            uintptr_t rest = (uintptr_t)header | (uintptr_t)((slice + 1) << 48);
            gc_push_to(w->pool, &w->out, rest);
        } else {
            to = length;
        }
        const char *data = (const char *)LYNX_ARRAY_DATA(array) + from * layout->size;
        for (int64_t i = from; i < to; i++, data += layout->size) {
            for (int32_t k = 0; k < layout->count; k++) gc_visit_field(w, data + layout->offsets[k]);
        }
        break;
    }
    default:
        break;
    }
}

/* Gives half of the worker's packet to others that have nothing to do: the older half, which
 * leads to more. */
static void gc_share(gc_worker *w) {
    gc_packet *packet = w->out;
    if (packet == NULL || packet->count < 4) return;
    size_t half = packet->count / 2;
    gc_packet *other;
    GC_WORK_LOCK();
    other = gc_packet_new();
    GC_WORK_UNLOCK();
    memcpy(other->items, packet->items, half * sizeof packet->items[0]);
    memmove(packet->items, packet->items + half, (packet->count - half) * sizeof packet->items[0]);
    other->count = half;
    packet->count -= half;
    gc_publish(w->pool, &other);
}

/* Scans what the worker has, up to `limit` items; false when nothing is left. */
static bool gc_scan_some(gc_worker *w, int limit) {
    while (limit-- > 0) {
        if (w->out == NULL || w->out->count == 0) {
            gc_flush(w);
            if ((w->out == NULL || w->out->count == 0) && !gc_take_packet(w)) return false;
        }
        /* Old objects that were stored into are not in the cache. */
        if (w->out->count > 4) GC_FETCH((void *)(w->out->items[w->out->count - 5] << 16 >> 16));
        gc_scan(w, w->out->items[--w->out->count]);
    }
    return true;
}

/*
 * The threads that help: in a pause they share its marking (gc_drain), and between pauses
 * they run the background cycle (gc_worker_main).
 */
static void gc_drain_as(gc_worker *w) {
    for (;;) {
        bool more = true;
        while (more && !GC_READ(bool, gc_drain_stop)) {
            more = gc_scan_some(w, 32);
            if (GC_READ(int, gc_idle) > 0 && GC_READ(size_t, w->pool->count) == 0) gc_share(w);
            if (w == &gc_pauser && gc_deadline != 0 && gc_now() > gc_deadline) {
                gc_drain_stop = true;
            }
        }
        if (more) {
            /* Out of time: what is left goes back to the background. */
            gc_flush(w);
            gc_publish(w->pool, &w->out);
        }
        GC_WORK_LOCK();
        if (w->pool->count > 0 && !gc_drain_stop) {
            GC_WORK_UNLOCK();
            continue;
        }
        if (++gc_idle == gc_joined) gc_open = false;
        GC_WORK_UNLOCK();
        for (;;) {
            if (!GC_READ(bool, gc_open)) return;
            if (GC_READ(size_t, w->pool->count) > 0 && !GC_READ(bool, gc_drain_stop)) break;
            GC_RELAX();
        }
        GC_WORK_LOCK();
        if (!gc_open) {
            GC_WORK_UNLOCK();
            return;
        }
        gc_idle--;
        GC_WORK_UNLOCK();
    }
}

/* Marks everything reachable from the pauser's items, with the helpers' help when there is
 * much. With a deadline, returns whether it got to the end. */
static bool gc_drain(gc_pool *pool, uint64_t deadline) {
    gc_worker *w = &gc_pauser;
    w->pool = pool;
    gc_deadline = deadline;
    gc_drain_stop = false;
    /* Most pauses are over before another thread would have done much. */
    uint64_t help = gc_helpers > 0 ? gc_now() + GC_HELP_AFTER : UINT64_MAX;
    while (gc_helpers == 0 || pool->count < 8) {
        if (!gc_scan_some(w, 256)) return true;
        uint64_t now = gc_now();
        if (deadline != 0 && now > deadline) {
            gc_flush(w);
            gc_publish(pool, &w->out);
            return false;
        }
        if (now > help) break;
    }
    w->shared = true;
    GC_WORK_LOCK();
    gc_joined = 1;
    gc_idle = 0;
    gc_open = true;
    gc_job++;
    GC_WORK_UNLOCK();
    GC_WORK_WAKE();
    gc_drain_as(w);
    /* Every helper that joined has left its last item: wait until it has its counts in. */
    for (bool waiting = true; waiting;) {
        /* With the lock, so that everything the helpers wrote is seen here. */
        GC_WORK_LOCK();
        waiting = gc_joined > 1;
        GC_WORK_UNLOCK();
        if (waiting) GC_RELAX();
    }
    w->shared = false;
    return !gc_drain_stop;
}

/* With the world stopped, or with the work lock held. */
static void gc_add_counts(gc_worker *w) {
    /* In the background there are none, and the program may be reading these. */
    if (w->promoted > 0) {
        gc_old += w->promoted;
        gc_traced += w->promoted_traced;
        gc_survived += w->promoted;
    }
    gc_next_old += w->promoted + w->shaded;
    gc_next_traced += w->promoted_traced + w->shaded_traced;
    w->promoted = w->promoted_traced = w->shaded = w->shaded_traced = 0;
}

/* Whether the running cycle has not reached an old object yet: a pause then follows its
 * pointers to new objects only, as the object itself may be dead. */
static bool gc_is_white(const gc_header *header) {
    return gc_state == GC_MARKING && header->mark == gc_white;
}

static void gc_scan_old_set(gc_worker *w, const gc_vec *set) {
    /* Objects promoted while this runs are scanned from the packets. */
    size_t count = set->count;
    for (size_t i = 0; i < count; i++) {
        if (i + 8 < count) GC_FETCH(set->items[i + 8]);
        gc_header *header = (gc_header *)set->items[i];
        /* The others wait in packets, which threads can share. */
        if (gc_is_white(header)) gc_scan(w, (uintptr_t)header);
        else gc_push_to(w->pool, &w->out, (uintptr_t)header);
    }
}

static void gc_scan_roots(gc_worker *w, bool old_sets) {
    if (old_sets) {
        w->shade = false;
        gc_scan_old_set(w, &gc_remembered);
        gc_scan_old_set(w, &gc_runtime_old);
        gc_flush(w);
        w->shade = true;
    }
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        /* The collecting thread's top is gc_collect's frame, its registers saved there. */
        gc_scan_range(w, t->top, t->bottom);
#if defined(GC_CONTEXT)
        if (t != gc_self) {
            gc_scan_range(w, (const char *)&t->context, (const char *)(&t->context + 1));
        }
#endif
        if (t->state != NULL) {
            gc_scan_range(w, (const char *)t->state, (const char *)t->state + t->state_size);
        }
    }
    for (size_t i = 0; i + 1 < gc_roots.count; i += 2) {
        const char *start = (const char *)gc_roots.items[i];
        gc_scan_range(w, start, start + (size_t)gc_roots.items[i + 1]);
    }
}

#if !defined(GC_CONTEXT)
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
#elif defined(__APPLE__)
    /* Not pthread_kill: it takes a lock of the thread library, which a thread that is
     * stopped already may hold, for example in pthread_join. */
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        if (t == gc_self) continue;
        if (thread_suspend(t->port) != KERN_SUCCESS) lynx_fatal("Fatal error: cannot stop a thread");
        mach_msg_type_number_t count = GC_REGISTERS_COUNT;
        /* Returns once the thread has really stopped. */
        if (thread_get_state(t->port, GC_REGISTERS, (thread_state_t)&t->context, &count) !=
            KERN_SUCCESS) {
            lynx_fatal("Fatal error: cannot stop a thread");
        }
        t->top = (char *)GC_STACK_POINTER(t->context) - GC_RED_ZONE;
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
#elif defined(__APPLE__)
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        if (t != gc_self) thread_resume(t->port);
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
    for (int list_ = 0; list_ < 2; list_++) {                                                \
        for (gc_chunk *chunk = list_ ? gc_blocks_pending : gc_blocks; chunk != NULL;         \
             chunk = chunk->all) {                                                           \
            for (char *at_ = chunk->cells; at_ < chunk->end; at_ += chunk->cell) {           \
                gc_header *header = (gc_header *)at_;                                        \
                body                                                                         \
            }                                                                                \
        }                                                                                    \
    }                                                                                        \
    for (int list_ = 0; list_ < 3; list_++) {                                                \
        for (gc_chunk *chunk = list_ == 0 ? gc_large : list_ == 1 ? gc_large_new             \
                                                                  : gc_large_pending;        \
             chunk != NULL; chunk = chunk->next) {                                           \
            gc_header *header = (gc_header *)chunk->cells;                                   \
            body                                                                             \
        }                                                                                    \
    }

/* LYNX_GC_VERIFY: traces everything again, on its own stack, and stops the program if a
 * live object is not marked. While a cycle runs, old objects may still be white. */
static void gc_check_visit(void *pointer) {
    uintptr_t at = (uintptr_t)pointer;
    gc_chunk *chunk;
    if (at < GC_GRANULE) return;
    gc_header *header = gc_find(at, &chunk);
    if (header == NULL || header->verify) return;
    if (header->mark != gc_target && header->mark != gc_white) {
        if (header->mark == gc_check_lost) gc_lost(header);
        /* Dead: only a stale value on a stack points to it (gc_mark). */
        if (header->mark != 0 || chunk->unswept) return;
        gc_lost(header);
    }
    header->verify = 1;
    if (header->kind != GC_ATOMIC) gc_vec_push(&gc_check_stack, header);
}

static void gc_check_range(const char *from, const char *to) {
    uintptr_t at = ((uintptr_t)from + sizeof(void *) - 1) & ~(uintptr_t)(sizeof(void *) - 1);
    for (; at + sizeof(void *) <= (uintptr_t)to; at += sizeof(void *)) {
        gc_check_visit(*(void *const *)at);
    }
}

static void gc_check(void) {
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        gc_check_range(t->top, t->bottom);
#if defined(GC_CONTEXT)
        if (t != gc_self) gc_check_range((const char *)&t->context, (const char *)(&t->context + 1));
#endif
        if (t->state != NULL) {
            gc_check_range((const char *)t->state, (const char *)t->state + t->state_size);
        }
    }
    for (size_t i = 0; i + 1 < gc_roots.count; i += 2) {
        const char *start = (const char *)gc_roots.items[i];
        gc_check_range(start, start + (size_t)gc_roots.items[i + 1]);
    }
    while (gc_check_stack.count > 0) {
        gc_header *header = (gc_header *)gc_check_stack.items[--gc_check_stack.count];
        const char *object = (const char *)(header + 1);
        if (header->kind == GC_CONSERVATIVE) {
            gc_chunk *chunk = NULL;
            gc_find((uintptr_t)header, &chunk);
            gc_check_range(object, chunk->large ? chunk->end : (char *)header + chunk->cell);
            continue;
        }
        const lynx_layout *layout = NULL;
        int64_t length = 1;
        if (header->kind == GC_OBJECT) {
            const lynx_class *klass = ((const lynx_object *)object)->klass;
            if (klass != NULL) layout = klass->layout;
        } else if (header->kind == GC_ARRAY) {
            const lynx_array *array = (const lynx_array *)object;
            layout = array->layout;
            length = array->length;
            object = (const char *)LYNX_ARRAY_DATA(array);
        }
        if (layout == NULL) continue;
        for (int64_t i = 0; i < length; i++, object += layout->size) {
            for (int32_t k = 0; k < layout->count; k++) {
                gc_check_visit(*(void *const *)(object + layout->offsets[k]));
            }
        }
    }
    GC_EACH_CELL(chunk, header, { header->verify = 0; })
    if (gc_block_sweeping != NULL) {
        gc_chunk *chunk = gc_block_sweeping;
        for (char *at = chunk->cells; at < chunk->end; at += chunk->cell) ((gc_header *)at)->verify = 0;
    }
}

/* Whether an object with this mark survived the last collections. While a cycle runs, both
 * its number and the one before are of live objects. */
static bool gc_is_live(const gc_header *header) {
    uint8_t epoch, target, mark;
    do {
        /* Another thread may collect meanwhile, which can stop this one anywhere: the mark
         * is read with the numbers it belongs to. */
        epoch = GC_READ(uint8_t, gc_epoch);
        target = GC_READ(uint8_t, gc_target);
        mark = GC_READ(uint8_t, header->mark);
    } while (epoch != GC_READ(uint8_t, gc_epoch) || target != GC_READ(uint8_t, gc_target));
    return mark == epoch || mark == target;
}

/* Frees a block's unmarked cells, for the thread that owns it. */
static void gc_sweep_block(gc_chunk *chunk) {
    gc_header *free = NULL;
    uint32_t count = 0;
    for (char *at = chunk->end - chunk->cell; at >= chunk->cells; at -= chunk->cell) {
        gc_header *header = (gc_header *)at;
        if (header->kind != GC_FREE) {
            if (gc_is_live(header)) continue;
            header->kind = GC_FREE;
        }
        *(gc_header **)(header + 1) = free;
        free = header;
        count++;
    }
    chunk->free = free;
    /* Threads that marked at the same time may have counted too few. */
    chunk->marked = (uint16_t)(chunk->count - count);
    chunk->unswept = 0;
    gc_self->cells += count;
}

static void gc_make_available(gc_chunk *chunk) {
    if (chunk->marked >= chunk->count || chunk->queued) return;
    chunk->next = gc_available[chunk->cls];
    gc_available[chunk->cls] = chunk;
    chunk->queued = 1;
}

/* After marking: the blocks that handed out cells since the last collection can be swept.
 * Those that a thread still allocates from wait for a later one. */
/* For LYNX_GC_VERIFY. In a block that a thread allocates from, a dead new object looks like a
 * live one until the block is swept. A stale value on a stack may point to it, and it to a
 * cell that was freed and used again: the check would take that new object for a lost one.
 * Without the check this is harmless: it only keeps some garbage. */
static void gc_clear_dead(gc_chunk *chunk) {
    if (chunk->unswept) return;
    for (char *at = chunk->cells; at < chunk->end; at += chunk->cell) {
        gc_header *header = (gc_header *)at;
        if (header->mark == 0) header->kind = GC_FREE;
    }
}

static void gc_finish_blocks(bool available) {
    size_t kept = 0;
    for (size_t i = 0; i < gc_dirty.count; i++) {
        gc_chunk *chunk = (gc_chunk *)gc_dirty.items[i];
        if (chunk->owned) {
            if (gc_verify) gc_clear_dead(chunk);
            gc_dirty.items[kept++] = chunk;
            continue;
        }
        /* A block that was taken twice is listed twice. */
        if (!chunk->dirty) continue;
        chunk->dirty = 0;
        chunk->unswept = 1;
        /* If it waits for the background sweep: that leaves it alone now. */
        chunk->swept = gc_epoch;
        if (available) gc_make_available(chunk);
    }
    gc_dirty.count = kept;
}

/* Large objects that were allocated since the last collection: the dead ones go to
 * gc_large_dead, which gc_free_large empties when the program runs again. */
static void gc_finish_large(void) {
    while (gc_large_new != NULL) {
        gc_chunk *chunk = gc_large_new;
        gc_large_new = chunk->next;
        bool live = ((gc_header *)chunk->cells)->mark == gc_target;
        gc_chunk **list = live ? &gc_large : &gc_large_dead;
        if (!live) gc_map_set((char *)chunk, chunk->cell, NULL);
        chunk->next = *list;
        *list = chunk;
    }
}

/* After a full pause: every block and large object. */
static void gc_finish_all(void) {
    gc_finish_blocks(false);
    for (int c = 0; c < GC_CLASSES; c++) gc_available[c] = NULL;
    for (gc_chunk **link = &gc_blocks; *link != NULL;) {
        gc_chunk *chunk = *link;
        chunk->swept = gc_epoch;
        if (chunk->owned) {
            link = &chunk->all;
            continue;
        }
        if (chunk->marked == 0 && !chunk->recent) {
            /* Empty, and nothing used it since the last collection: back to the system. */
            *link = chunk->all;
            gc_map_set((char *)chunk, GC_GRANULE, NULL);
            gc_heap -= GC_GRANULE;
            gc_block_free(chunk);
            continue;
        }
        chunk->recent = 0;
        chunk->unswept = 1;
        chunk->queued = 0;
        gc_make_available(chunk);
        link = &chunk->all;
    }
    gc_finish_large();
    for (gc_chunk **link = &gc_large; *link != NULL;) {
        gc_chunk *chunk = *link;
        if (((gc_header *)chunk->cells)->mark == gc_target) {
            link = &chunk->next;
            continue;
        }
        *link = chunk->next;
        gc_map_set((char *)chunk, chunk->cell, NULL);
        chunk->next = gc_large_dead;
        gc_large_dead = chunk;
    }
}

/* Keeps a dead large object's region for the next one of its size, or gives it back. With
 * the lock held. */
static void gc_free_region(gc_chunk *chunk) {
    if (chunk->cell <= GC_LARGE_RESERVE - gc_spare_bytes) {
        chunk->marked = 0;
        chunk->next = gc_spare;
        gc_spare = chunk;
        gc_spare_bytes += chunk->cell;
        return;
    }
    gc_heap -= chunk->cell;
    gc_os_free(chunk, chunk->cell);
}

/* What a collection leaves to do once the program runs again. With the lock held. */
static void gc_free_large(bool full) {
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
    while (gc_large_dead != NULL) {
        gc_chunk *chunk = gc_large_dead;
        gc_large_dead = chunk->next;
        gc_free_region(chunk);
    }
}

/* The number of the next cycle or full pause. 0 is for new objects, 255 for none. By the
 * time a number is used again, every block was swept many times: no object still has it. */
static uint8_t gc_next_epoch(void) { return gc_epoch == GC_NO_EPOCH - 1 ? 1 : (uint8_t)(gc_epoch + 1); }

static void gc_new_epoch(void) {
    gc_white = gc_epoch;
    gc_target = gc_next_epoch();
    gc_next_old = gc_next_traced = 0;
}

static void gc_set_full_at(void) {
    gc_full_at = gc_old * 2 > GC_MIN_FULL ? gc_old * 2 : GC_MIN_FULL;
}

/* The end of a cycle, when nothing gray is left: what is still white is dead. The background
 * sweeps the blocks (gc_sweep_pending); until then the program gets new ones. */
static void gc_end_cycle(void) {
    gc_epoch = gc_target;
    gc_white = GC_NO_EPOCH;
    gc_old = gc_next_old;
    gc_traced = gc_next_traced;
    gc_vec swap = gc_runtime_old;
    gc_runtime_old = gc_runtime_next;
    gc_runtime_next = swap;
    gc_runtime_next.count = 0;
    for (int c = 0; c < GC_CLASSES; c++) gc_available[c] = NULL;
    gc_blocks_pending = gc_blocks;
    gc_blocks = NULL;
    gc_large_pending = gc_large;
    gc_large = NULL;
    gc_set_full_at();
    gc_state = GC_SWEEPING;
    gc_counts[1]++;
}

/* Background work stops at a safe point before the world does, so that waiting for it is
 * not part of the pause. With the lock held, which keeps other collections out. */
static void gc_park(void) {
    if (!gc_background) return;
    GC_WORK_LOCK();
    gc_parking = true;
    while (gc_running > 0) GC_WORK_WAIT();
    GC_WORK_UNLOCK();
}

static void gc_unpark(void) {
    if (!gc_background) return;
    GC_WORK_LOCK();
    gc_parking = false;
    GC_WORK_UNLOCK();
    GC_WORK_WAKE();
}

/* New bytes between collections: more while pauses are short and many new objects survive,
 * as waiting lets more of them die, and fewer when a pause takes too long. */
static void gc_adapt(uint64_t pause, size_t allocated) {
    /* A collection that came early, for large objects or a stress test, says little. */
    if (allocated < gc_young) return;
    size_t most = gc_old / 4 > GC_MAX_YOUNG ? gc_old / 4 : GC_MAX_YOUNG;
    bool small = gc_old < GC_SMALL_HEAP;
    uint64_t goal = small ? GC_SMALL_PAUSE_GOAL : GC_PAUSE_GOAL;
    if (pause > goal && gc_young > GC_LEAST_YOUNG) {
        gc_young /= 2;
    } else if (pause < (small ? goal : goal / 3) && gc_young < most &&
               (!small || gc_old + 2 * gc_young < GC_SMALL_HEAP) &&
               (gc_survived > allocated / 4 || gc_old / 4 > gc_young || gc_young < GC_MIN_YOUNG)) {
        gc_young *= 2;
    } else if (gc_survived < allocated / 16 && gc_young > GC_MIN_YOUNG && gc_old / 4 < gc_young) {
        gc_young /= 2;
    }
}

/* GC_MINOR frees new objects that died, and follows new pointers for a running cycle.
 * GC_START does the same and starts a cycle, GC_END ends one if little is left to mark, and
 * GC_FULL marks and frees everything while the program waits. With the lock held. The
 * collecting thread's stack is scanned from this frame, the same for marking and for
 * LYNX_GC_VERIFY's trace: below it lie only the collector's own frames and stale values. */
static GC_NOINLINE void gc_collect(gc_kind wanted) {
    jmp_buf registers;
#if !defined(_MSC_VER)
    /* Spills the callee-saved registers, which glibc's jmp_buf may hold mangled. */
    __builtin_unwind_init();
#endif
    setjmp(registers);
    char here = 0;
    gc_kind kind = wanted;
    if (gc_self != NULL) gc_self->top = (char *)&registers < &here ? (char *)&registers : &here;
    gc_park();
    uint64_t start = gc_now();
    gc_stop_world();
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        for (uint32_t i = 0; i < t->remembered_count; i++) {
            if (t->remembered[i] != NULL) gc_vec_push(&gc_remembered, t->remembered[i]);
            /* The thread may have been stopped while adding one: it then counts these again. */
            t->remembered[i] = NULL;
        }
        t->remembered_count = 0;
    }
    /* They are still old: the barrier applies to them again. */
    for (size_t i = 0; i < gc_remembered.count; i++) ((gc_header *)gc_remembered.items[i])->barrier = 1;
    if (gc_state != GC_IDLE && (kind == GC_START || kind == GC_FULL)) kind = GC_MINOR;
    gc_worker *w = &gc_pauser;
    w->young = w->shade = true;
    w->defer = false;
    w->pool = &gc_now_pool;
    gc_survived = 0;
    bool full = kind == GC_FULL, ended = full;
    if (full) {
        gc_new_epoch();
        for (gc_chunk *chunk = gc_blocks; chunk != NULL; chunk = chunk->all) chunk->marked = 0;
        gc_remembered.count = 0;
        gc_runtime_old.count = 0;
        gc_scan_roots(w, false);
        gc_drain(&gc_now_pool, 0);
        gc_epoch = gc_target;
    } else {
        if (kind == GC_START) {
            gc_new_epoch();
            gc_runtime_next.count = 0;
            gc_state = GC_MARKING;
        }
        w->defer = gc_state == GC_MARKING;
        gc_scan_roots(w, true);
        gc_drain(&gc_now_pool, 0);
        gc_publish(&gc_cycle_pool, &w->grey);
        /* Marking fell far behind the program, though its threads help (gc_assist). */
        bool late = gc_state == GC_MARKING && gc_old > 4 * gc_full_at;
        if (kind == GC_END || late) {
            w->defer = false;
            w->pool = &gc_cycle_pool;
            /* A little longer each time, so that it ends even while the program keeps making
             * more to mark. */
            uint64_t most = (uint64_t)GC_PAUSE_GOAL / 2 * (uint64_t)(8 + gc_tries++) / 8;
            ended = gc_drain(&gc_cycle_pool, late ? 0 : start + most);
        }
    }
    gc_add_counts(w);
    uint8_t white_before = gc_white;
    if (full) {
        gc_white = GC_NO_EPOCH;
        gc_old = gc_next_old;
        gc_traced = gc_next_traced;
    }
    uint64_t marked = gc_now();
    gc_mark_total += marked - start;
    if (gc_verify) {
        /* After a cycle, no live object may be white. */
        uint8_t white = gc_white;
        gc_check_lost = ended ? white_before : GC_NO_EPOCH;
        if (ended) gc_white = GC_NO_EPOCH;
        gc_check();
        gc_white = white;
    }
    if (full) {
        gc_finish_all();
        gc_set_full_at();
        gc_counts[1]++;
    } else {
        gc_finish_blocks(true);
        gc_finish_large();
        if (ended) {
            gc_end_cycle();
            gc_tries = 0;
        }
        if (kind != GC_END) gc_counts[0]++;
    }
    gc_remembered.count = 0;
    for (gc_thread *t = gc_threads; t != NULL; t = t->next) {
        /* Its barrier goes off when the thread runs again, so it stays remembered. */
        if (t->remembering != NULL) gc_vec_push(&gc_remembered, t->remembering);
    }
    size_t allocated = gc_allocated;
    gc_allocated = 0;
    gc_large_allocated = 0;
    gc_start_world();
    uint64_t end = gc_now();
    uint64_t pause = end - start;
    gc_sweep_total += end - marked;
    gc_pause_total += pause;
    if (pause > gc_pause_max) gc_pause_max = pause;
    gc_paused_at = end;
    gc_paused_for = pause;
    gc_adapt(pause, allocated);
    gc_free_large(ended);
    /* A thread is started only for a program that needs it. */
    if (gc_state != GC_IDLE) gc_start_workers(1);
    if (marked - start > GC_HELP_AFTER) gc_start_workers(gc_threads_wanted);
    gc_unpark();
}

/* Frees the blocks and large objects of the cycle that ended. It holds the lock only between
 * blocks, and a pause may happen while it looks at one: the block has no live object that
 * the pause could change, and dead ones look dead before and after. */
static void gc_sweep_pending(void) {
    for (;;) {
        GC_LOCK();
        gc_chunk *chunk = gc_blocks_pending;
        if (chunk == NULL) break;
        gc_blocks_pending = chunk->all;
        if (chunk->owned || chunk->dirty || chunk->swept == gc_epoch) {
            /* In use since the cycle ended, or for longer: its dead cells are freed by the
             * thread that next allocates from it. */
            chunk->swept = gc_epoch;
            chunk->all = gc_blocks;
            gc_blocks = chunk;
            GC_UNLOCK();
            continue;
        }
        gc_block_sweeping = chunk;
        GC_UNLOCK();
        /* No other thread uses the block now: it is in no list. */
        uint32_t live = 0;
        for (char *at = chunk->cells; at < chunk->end; at += chunk->cell) {
            gc_header *header = (gc_header *)at;
            if (header->kind == GC_FREE) continue;
            if (header->mark == gc_epoch) {
                live++;
                continue;
            }
            header->kind = GC_FREE;
            header->mark = 0;
        }
        bool empty = live == 0 && !chunk->recent;
        GC_LOCK();
        gc_block_sweeping = NULL;
        if (empty) {
            gc_map_set((char *)chunk, GC_GRANULE, NULL);
            gc_heap -= GC_GRANULE;
            gc_block_free(chunk);
        } else {
            chunk->marked = (uint16_t)live;
            chunk->swept = gc_epoch;
            chunk->recent = 0;
            chunk->unswept = 1;
            chunk->queued = 0;
            chunk->all = gc_blocks;
            gc_blocks = chunk;
            gc_make_available(chunk);
        }
        GC_UNLOCK();
    }
    for (int count = 1; gc_large_pending != NULL; count++) {
        gc_chunk *chunk = gc_large_pending;
        gc_large_pending = chunk->next;
        if (((gc_header *)chunk->cells)->mark == gc_epoch) {
            chunk->next = gc_large;
            gc_large = chunk;
        } else {
            gc_map_set((char *)chunk, chunk->cell, NULL);
            gc_free_region(chunk);
        }
        if (count % 16 == 0) {
            GC_UNLOCK();
            GC_LOCK();
        }
    }
    gc_state = GC_IDLE;
    GC_UNLOCK();
}

/* One thread of the background: marks and sweeps between pauses, and helps in them. */
LYNX_NORETURN static void gc_worker_main(gc_worker *w) {
    int job = 0;
    GC_WORK_LOCK();
    for (;;) {
        if (gc_open && job != gc_job) {
            job = gc_job;
            gc_joined++;
            gc_worker background = *w;
            w->pool = gc_pauser.pool;
            w->young = true;
            w->shade = gc_pauser.shade;
            w->defer = gc_pauser.defer;
            w->shared = true;
            GC_WORK_UNLOCK();
            gc_drain_as(w);
            gc_publish(&gc_cycle_pool, &w->grey);
            GC_WORK_LOCK();
            gc_add_counts(w);
            w->pool = background.pool;
            w->young = background.young;
            w->shade = background.shade;
            w->defer = background.defer;
            gc_joined--;
            continue;
        }
        if (!gc_parking && gc_state == GC_MARKING && gc_cycle_pool.count > 0 &&
            w->id < gc_threads_marking) {
            gc_running++;
            GC_WORK_UNLOCK();
            while (!GC_READ(bool, gc_parking) && gc_scan_some(w, 32)) {
                if (GC_READ(int, gc_sleeping) > 0 && GC_READ(size_t, gc_cycle_pool.count) == 0) {
                    gc_share(w);
                }
            }
            /* A pause may free what the waiting pointers point to. */
            gc_flush(w);
            gc_publish(&gc_cycle_pool, &w->out);
            GC_WORK_LOCK();
            gc_add_counts(w);
            gc_running--;
            GC_WORK_WAKE();
            continue;
        }
        if (w->id == 0 && !gc_parking && gc_state == GC_SWEEPING) {
            GC_WORK_UNLOCK();
            gc_sweep_pending();
            GC_WORK_LOCK();
            continue;
        }
        if (w->id == 0 && !gc_parking && gc_state == GC_MARKING && gc_running == 0 &&
            gc_cycle_pool.count == 0) {
            GC_WORK_UNLOCK();
            GC_LOCK();
            /* Another thread's pause may have ended it meanwhile. */
            if (gc_state == GC_MARKING) gc_collect(GC_END);
            GC_UNLOCK();
            GC_WORK_LOCK();
            continue;
        }
        /* Only those that mark between pauses are worth waking for a packet. */
        int waits = w->id < gc_threads_marking;
        gc_sleeping += waits;
        GC_WORK_WAIT();
        gc_sleeping -= waits;
    }
}

#if defined(_WIN32)
static DWORD WINAPI gc_worker_start(void *worker) {
    gc_worker_main((gc_worker *)worker);
}
#else
static void *gc_worker_start(void *worker) {
    gc_worker_main((gc_worker *)worker);
}
#endif

/* When the program makes old objects faster than the background marks them, the thread that
 * allocates marks some itself: only it waits, and it has to allocate less meanwhile. With
 * the lock held, which keeps pauses out. */
static void gc_assist(void) {
    static gc_worker assistant;
    if (gc_state != GC_MARKING || gc_old < gc_full_at + gc_full_at / 4) return;
    gc_worker *w = &assistant;
    w->pool = &gc_cycle_pool;
    w->shade = true;
    w->shared = true;
    uint64_t until = gc_now() + GC_PAUSE_GOAL / 2;
    while (gc_scan_some(w, 256) && gc_now() < until) {
    }
    gc_flush(w);
    gc_publish(&gc_cycle_pool, &w->out);
    GC_WORK_LOCK();
    gc_add_counts(w);
    GC_WORK_UNLOCK();
}

/* Starts background threads until there are `count`. With the lock held, and the world
 * running: starting one allocates. */
static void gc_start_workers(int count) {
    static gc_worker workers[GC_MAX_THREADS];
    while (gc_helpers < count) {
        gc_worker *w = &workers[gc_helpers];
        w->id = gc_helpers;
        w->pool = &gc_cycle_pool;
        w->shade = true;
        w->shared = true;
#if defined(_WIN32)
        HANDLE thread = CreateThread(NULL, 0, gc_worker_start, w, 0, NULL);
        bool started = thread != NULL;
        if (started) CloseHandle(thread);
#else
        /* Signals are for the program's threads. */
        sigset_t all, before;
        sigfillset(&all);
        pthread_sigmask(SIG_SETMASK, &all, &before);
        pthread_t thread;
        bool started = pthread_create(&thread, NULL, gc_worker_start, w) == 0;
        if (started) pthread_detach(thread);
        pthread_sigmask(SIG_SETMASK, &before, NULL);
#endif
        if (!started) {
            /* Without any, a cycle could never end. */
            if (gc_helpers == 0) lynx_fatal("Fatal error: cannot start the collector's thread");
            return;
        }
        gc_helpers++;
        gc_background = true;
    }
}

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
    chunk->recent = 1;
    if (!chunk->dirty) gc_vec_push(&gc_dirty, chunk);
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
        uint64_t turn = (gc_counts[0] + gc_counts[1]) % 8;
        gc_collect(turn == 7 ? GC_FULL : turn == 3 && gc_concurrent ? GC_START : GC_MINOR);
        return;
    }
    bool cheap = gc_state == GC_IDLE && gc_traced < GC_CHEAP_TRACE;
    if (gc_allocated < gc_young && !(cheap && gc_large_allocated >= GC_LARGE_YOUNG)) return;
    if (cheap) gc_collect(GC_FULL);
    else if (gc_old >= gc_full_at) gc_collect(gc_concurrent ? GC_START : GC_FULL);
    else gc_collect(GC_MINOR);
    gc_assist();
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
    chunk->next = gc_large_new;
    gc_large_new = chunk;
    /* Set up before other threads can find it. */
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

/* A collection because many old objects changed. With the lock held. */
static GC_NOINLINE void gc_collect_changed(void) {
    uint64_t since = gc_now() - gc_paused_at;
    if (since < 8 * gc_paused_for && gc_remember_limit < GC_REMEMBER_MOST) {
        gc_remember_limit *= 2;
        return;
    }
    if (since > 64 * gc_paused_for && gc_remember_limit > GC_REMEMBER_LEAST) gc_remember_limit /= 2;
    gc_collect(GC_MINOR);
}

/* Whether the next pause need not know that `value` was stored into an old object: it is old
 * too, and a running cycle has reached it already, or it is not on the heap at all. If a
 * pause comes before the store, it finds the value in a register. */
static bool gc_is_settled(void *value) {
    gc_header *header = (uintptr_t)value < GC_GRANULE ? NULL : gc_find((uintptr_t)value, NULL);
    return header == NULL || GC_READ(uint8_t, header->mark) == GC_READ(uint8_t, gc_target);
}

void lynx_gc_store(void *object, void *value) {
    const gc_header *header = (const gc_header *)object - 1;
    /* A short array is scanned faster than several values are looked up. */
    bool look = header->kind != GC_ARRAY || ((const lynx_array *)object)->length > GC_SLICE;
    if (look && gc_is_settled(value)) return;
    lynx_gc_remember(object);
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
        if (gc_remembered.count >= gc_remember_limit && gc_old >= GC_SMALL_HEAP) gc_collect_changed();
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
#elif defined(__APPLE__)
    t->port = pthread_mach_thread_np(pthread_self());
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
    for (gc_chunk *chunk = gc_blocks_pending; chunk != NULL; chunk = chunk->all) blocks++;
    for (gc_chunk *chunk = gc_large; chunk != NULL; chunk = chunk->next) large++;
    for (gc_chunk *chunk = gc_large_new; chunk != NULL; chunk = chunk->next) large++;
    for (gc_chunk *chunk = gc_large_pending; chunk != NULL; chunk = chunk->next) large++;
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

#if defined(GC_CONTEXT)
/* Ending a process first ends its other threads. If one of them had stopped this thread for a
 * collection, nothing would ever let it run again. So no collection starts from here on: the
 * lock is never given back. Only a fatal error inside the collector exits with the lock held
 * already, which is why this stops trying after a second. */
static void gc_exit(void) {
    uint64_t until = gc_now() + 1000000000u;
    while (!GC_TRY_LOCK() && gc_now() < until) GC_RELAX();
}
#endif

static void gc_init(void *bottom) {
#if defined(GC_CONTEXT)
    /* Registered first, so that it runs last: the others take the lock. */
    atexit(gc_exit);
#endif
    for (size_t size = 0, c = 0; size <= GC_SMALL_MAX / 16; size++) {
        while (gc_class_size[c] < size * 16) c++;
        gc_class_of[size] = (uint8_t)c;
    }
    const char *stress = getenv("LYNX_GC_STRESS");
    if (stress != NULL) gc_stress = atoi(stress) > 0 ? atoi(stress) : 0;
    const char *verify = getenv("LYNX_GC_VERIFY");
    gc_verify = verify != NULL && strcmp(verify, "0") != 0;
    const char *concurrent = getenv("LYNX_GC_CONCURRENT");
    gc_concurrent = concurrent == NULL || strcmp(concurrent, "0") != 0;
#if defined(_WIN32)
    SYSTEM_INFO system;
    GetSystemInfo(&system);
    int processors = (int)system.dwNumberOfProcessors;
#else
    int processors = (int)sysconf(_SC_NPROCESSORS_ONLN);
#endif
    /* The thread that pauses the program marks too. */
    const char *threads = getenv("LYNX_GC_THREADS");
    int marking = threads != NULL ? atoi(threads) : processors < 4 ? processors : 4;
    gc_threads_wanted = marking < 1 ? 0 : marking > GC_MAX_THREADS ? GC_MAX_THREADS - 1 : marking - 1;
    gc_threads_marking = processors >= 8 && gc_threads_wanted >= 2 ? 2 : 1;
    const char *stats = getenv("LYNX_GC_STATS");
    if (stats != NULL && strcmp(stats, "0") != 0) atexit(gc_print_stats);
    const char *profile = getenv("LYNX_GC_PROFILE");
    if (profile != NULL && strcmp(profile, "0") != 0 && gc_stress == 0) {
        gc_profile = true;
        atexit(gc_print_profile);
    }
#if !defined(GC_CONTEXT)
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

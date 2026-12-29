#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

/* Open addressing with linear probing, doubled when half full. */
typedef struct { int key, value; bool used; } Entry;
typedef struct { Entry *entries; uint32_t capacity, count; } Map;

static Entry *find(Map *map, int key) {
    uint32_t slot = ((uint32_t)key * 2654435769u) & (map->capacity - 1);
    while (map->entries[slot].used && map->entries[slot].key != key) {
        slot = (slot + 1) & (map->capacity - 1);
    }
    return &map->entries[slot];
}

static void put(Map *map, int key, int value) {
    if (map->count * 2 >= map->capacity) {
        Map larger = {NULL, map->capacity == 0 ? 16 : map->capacity * 2, map->count};
        larger.entries = calloc(larger.capacity, sizeof(Entry));
        for (uint32_t i = 0; i < map->capacity; i++) {
            if (map->entries[i].used) *find(&larger, map->entries[i].key) = map->entries[i];
        }
        free(map->entries);
        *map = larger;
    }
    Entry *entry = find(map, key);
    if (!entry->used) map->count++;
    *entry = (Entry){key, value, true};
}

int main(void) {
    long long sum = 0;
    for (int round = 0; round < 10; round++) {
        Map squares = {0};
        for (int i = 0; i < 100000; i++) put(&squares, i * 7, i % 1000);
        for (int i = 0; i < 700000; i++) {
            Entry *entry = find(&squares, i);
            sum += entry->used ? entry->value : 1;
        }
        free(squares.entries);
    }
    printf("%lld\n", sum);
    return 0;
}

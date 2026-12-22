#include <stdio.h>
#include <stdlib.h>

/* A growable array, like List<integer>. */
typedef struct { int *items; int size, capacity; } List;

static void add(List *list, int value) {
    if (list->size == list->capacity) {
        list->capacity = list->capacity == 0 ? 8 : list->capacity * 2;
        list->items = realloc(list->items, (size_t)list->capacity * sizeof(int));
    }
    list->items[list->size++] = value;
}

int main(void) {
    long long sum = 0;
    for (int round = 0; round < 60; round++) {
        List numbers = {0};
        for (int i = 0; i < 200000; i++) add(&numbers, i % 1000);
        for (int i = 0; i < numbers.size; i++) sum += numbers.items[i];
        free(numbers.items);
    }
    printf("%lld\n", sum);
    return 0;
}

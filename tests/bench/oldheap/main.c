#include <stdio.h>
#include <stdlib.h>

typedef struct { int value; } Item;
typedef struct { Item *item; } Slot;

static Item *item(int value) {
    Item *made = malloc(sizeof *made);
    made->value = value;
    return made;
}

int main(void) {
    int count = 200000;
    Slot **slots = malloc((size_t)count * sizeof *slots);
    for (int i = 0; i < count; i++) {
        slots[i] = malloc(sizeof **slots);
        slots[i]->item = item(i);
    }
    long long seed = 42, sum = 0;
    for (int i = 0; i < 1000000; i++) {
        seed = (seed * 1103515245 + 12345) % 2147483648LL;
        Slot *slot = slots[seed % count];
        sum += slot->item->value;
        free(slot->item);
        slot->item = item(i);
    }
    for (int i = 0; i < count; i++) {
        free(slots[i]->item);
        free(slots[i]);
    }
    free(slots);
    printf("%lld\n", sum);
    return 0;
}

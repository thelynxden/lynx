#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>

int main(void) {
    int limit = 50000000;
    bool *composite = calloc((size_t)limit + 1, sizeof(bool));
    int count = 0;
    for (int i = 2; i <= limit; i++) {
        if (!composite[i]) {
            count++;
            for (long long j = (long long)i * i; j <= limit; j += i) composite[j] = true;
        }
    }
    printf("%d\n", count);
    free(composite);
    return 0;
}

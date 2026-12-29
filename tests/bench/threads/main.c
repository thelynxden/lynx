#include <stdio.h>
#include <stdlib.h>
#if defined(_WIN32)
#include <windows.h>
#else
#include <pthread.h>
#endif

typedef struct Node { struct Node *left, *right; } Node;

static Node *make(int depth) {
    Node *node = malloc(sizeof *node);
    node->left = depth == 0 ? NULL : make(depth - 1);
    node->right = depth == 0 ? NULL : make(depth - 1);
    return node;
}

static int check(const Node *node) {
    if (node->left == NULL || node->right == NULL) return 1;
    return 1 + check(node->left) + check(node->right);
}

static void release(Node *node) {
    if (node == NULL) return;
    release(node->left);
    release(node->right);
    free(node);
}

static void work(long long *sum) {
    for (int i = 0; i < 400; i++) {
        Node *tree = make(10);
        *sum += check(tree);
        release(tree);
    }
}

#if defined(_WIN32)
static DWORD WINAPI run(void *sum) { work(sum); return 0; }
#else
static void *run(void *sum) { work(sum); return NULL; }
#endif

int main(void) {
    long long sums[4] = {0}, total = 0;
#if defined(_WIN32)
    HANDLE threads[4];
    for (int t = 0; t < 4; t++) threads[t] = CreateThread(NULL, 0, run, &sums[t], 0, NULL);
    WaitForMultipleObjects(4, threads, TRUE, INFINITE);
#else
    pthread_t threads[4];
    for (int t = 0; t < 4; t++) pthread_create(&threads[t], NULL, run, &sums[t]);
    for (int t = 0; t < 4; t++) pthread_join(threads[t], NULL);
#endif
    for (int t = 0; t < 4; t++) total += sums[t];
    printf("%lld\n", total);
    return 0;
}

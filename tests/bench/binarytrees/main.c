#include <stdio.h>
#include <stdlib.h>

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

int main(void) {
    int max_depth = 16;
    Node *stretch = make(max_depth + 1);
    long long total = check(stretch);
    release(stretch);
    Node *long_lived = make(max_depth);
    for (int depth = 4; depth <= max_depth; depth += 2) {
        int iterations = 1 << (max_depth - depth + 4);
        for (int i = 0; i < iterations; i++) {
            Node *tree = make(depth);
            total += check(tree);
            release(tree);
        }
    }
    total += check(long_lived);
    release(long_lived);
    printf("%lld\n", total);
    return 0;
}

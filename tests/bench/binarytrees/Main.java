public class Main {
    static final class Node {
        final Node left, right;
        Node(Node left, Node right) { this.left = left; this.right = right; }
    }

    static Node make(int depth) {
        return depth == 0 ? new Node(null, null) : new Node(make(depth - 1), make(depth - 1));
    }

    static int check(Node node) {
        if (node.left == null || node.right == null) return 1;
        return 1 + check(node.left) + check(node.right);
    }

    public static void main(String[] args) {
        int maxDepth = 16;
        long total = check(make(maxDepth + 1));
        Node longLived = make(maxDepth);
        for (int depth = 4; depth <= maxDepth; depth += 2) {
            int iterations = 1 << (maxDepth - depth + 4);
            for (int i = 0; i < iterations; i++) total += check(make(depth));
        }
        total += check(longLived);
        System.out.println(total);
    }
}

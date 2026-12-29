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

    public static void main(String[] args) throws InterruptedException {
        long[] sums = new long[4];
        Thread[] threads = new Thread[4];
        for (int t = 0; t < 4; t++) {
            int index = t;
            threads[t] = new Thread(() -> {
                long sum = 0;
                for (int i = 0; i < 400; i++) sum += check(make(10));
                sums[index] = sum;
            });
            threads[t].start();
        }
        long total = 0;
        for (int t = 0; t < 4; t++) {
            threads[t].join();
            total += sums[t];
        }
        System.out.println(total);
    }
}

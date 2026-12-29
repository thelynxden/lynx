import java.util.HashMap;

public class Main {
    public static void main(String[] args) {
        long sum = 0;
        for (int round = 0; round < 10; round++) {
            HashMap<Integer, Integer> squares = new HashMap<>();
            for (int i = 0; i < 100000; i++) squares.put(i * 7, i % 1000);
            for (int i = 0; i < 700000; i++) sum += squares.getOrDefault(i, 1);
        }
        System.out.println(sum);
    }
}

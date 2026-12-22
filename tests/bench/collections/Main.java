import java.util.ArrayList;

public class Main {
    public static void main(String[] args) {
        long sum = 0;
        for (int round = 0; round < 60; round++) {
            ArrayList<Integer> numbers = new ArrayList<>();
            for (int i = 0; i < 200000; i++) numbers.add(i % 1000);
            for (int n : numbers) sum += n;
        }
        System.out.println(sum);
    }
}

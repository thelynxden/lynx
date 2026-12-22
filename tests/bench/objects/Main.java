public class Main {
    interface Shape {
        double area();
    }

    static final class Square implements Shape {
        private final double side;
        Square(double side) { this.side = side; }
        public double area() { return side * side; }
    }

    static final class Circle implements Shape {
        private final double radius;
        Circle(double radius) { this.radius = radius; }
        public double area() { return 3.0 * radius * radius; }
    }

    public static void main(String[] args) {
        double total = 0.0;
        for (int i = 0; i < 10000000; i++) {
            Shape shape = i % 2 == 0 ? new Square(i % 10) : new Circle(i % 7);
            total += shape.area();
        }
        System.out.println((long) total);
    }
}

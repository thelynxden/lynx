trait Shape {
    fn area(&self) -> f64;
}

struct Square {
    side: f64,
}

struct Circle {
    radius: f64,
}

impl Shape for Square {
    fn area(&self) -> f64 {
        self.side * self.side
    }
}

impl Shape for Circle {
    fn area(&self) -> f64 {
        3.0 * self.radius * self.radius
    }
}

fn main() {
    let mut total = 0.0f64;
    for i in 0..10_000_000 {
        // A boxed trait object, like an allocated object behind an interface.
        let shape: Box<dyn Shape> = if i % 2 == 0 {
            Box::new(Square { side: (i % 10) as f64 })
        } else {
            Box::new(Circle { radius: (i % 7) as f64 })
        };
        total += shape.area();
    }
    println!("{}", total as i64);
}

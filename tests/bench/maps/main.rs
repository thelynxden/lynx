use std::collections::HashMap;

fn main() {
    let mut sum: i64 = 0;
    for _ in 0..10 {
        let mut squares: HashMap<i32, i32> = HashMap::new();
        for i in 0..100_000 {
            squares.insert(i * 7, i % 1000);
        }
        for i in 0..700_000 {
            sum += *squares.get(&i).unwrap_or(&1) as i64;
        }
    }
    println!("{sum}");
}

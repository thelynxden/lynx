fn main() {
    let mut sum: i64 = 0;
    for _ in 0..60 {
        let mut numbers: Vec<i32> = Vec::new();
        for i in 0..200_000 {
            numbers.push(i % 1000);
        }
        for n in &numbers {
            sum += *n as i64;
        }
    }
    println!("{sum}");
}

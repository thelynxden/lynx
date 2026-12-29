struct Item {
    value: i32,
}

struct Slot {
    item: Box<Item>,
}

fn main() {
    let count = 200_000;
    let mut slots: Vec<Box<Slot>> = (0..count)
        .map(|i| Box::new(Slot { item: Box::new(Item { value: i }) }))
        .collect();
    let mut seed: i64 = 42;
    let mut sum: i64 = 0;
    for i in 0..1_000_000 {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        let slot = &mut slots[(seed % count as i64) as usize];
        sum += slot.item.value as i64;
        slot.item = Box::new(Item { value: i });
    }
    println!("{sum}");
}

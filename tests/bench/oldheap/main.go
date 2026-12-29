package main

import "fmt"

type Item struct{ value int32 }

type Slot struct{ item *Item }

func main() {
	count := 200000
	slots := make([]*Slot, count)
	for i := range slots {
		slots[i] = &Slot{&Item{int32(i)}}
	}
	seed, sum := int64(42), int64(0)
	for i := 0; i < 1000000; i++ {
		seed = (seed*1103515245 + 12345) % 2147483648
		slot := slots[seed%int64(count)]
		sum += int64(slot.item.value)
		slot.item = &Item{int32(i)}
	}
	fmt.Println(sum)
}

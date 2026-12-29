package main

import "fmt"

func main() {
	sum := int64(0)
	for round := 0; round < 10; round++ {
		squares := map[int32]int32{}
		for i := int32(0); i < 100000; i++ {
			squares[i*7] = i % 1000
		}
		for i := int32(0); i < 700000; i++ {
			if value, ok := squares[i]; ok {
				sum += int64(value)
			} else {
				sum++
			}
		}
	}
	fmt.Println(sum)
}

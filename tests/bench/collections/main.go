package main

import "fmt"

func main() {
	var sum int64
	for round := 0; round < 60; round++ {
		var numbers []int32
		for i := 0; i < 200000; i++ {
			numbers = append(numbers, int32(i%1000))
		}
		for _, n := range numbers {
			sum += int64(n)
		}
	}
	fmt.Println(sum)
}

package main

import "fmt"

type Node struct{ left, right *Node }

func make_(depth int) *Node {
	if depth == 0 {
		return &Node{}
	}
	return &Node{make_(depth - 1), make_(depth - 1)}
}

func check(node *Node) int {
	if node.left == nil || node.right == nil {
		return 1
	}
	return 1 + check(node.left) + check(node.right)
}

func main() {
	sums := make(chan int64)
	for t := 0; t < 4; t++ {
		go func() {
			sum := int64(0)
			for i := 0; i < 400; i++ {
				sum += int64(check(make_(10)))
			}
			sums <- sum
		}()
	}
	total := int64(0)
	for t := 0; t < 4; t++ {
		total += <-sums
	}
	fmt.Println(total)
}

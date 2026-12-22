package main

import "fmt"

type Node struct{ left, right *Node }

func make(depth int) *Node {
	if depth == 0 {
		return &Node{}
	}
	return &Node{make(depth - 1), make(depth - 1)}
}

func check(node *Node) int {
	if node.left == nil || node.right == nil {
		return 1
	}
	return 1 + check(node.left) + check(node.right)
}

func main() {
	maxDepth := 16
	total := int64(check(make(maxDepth + 1)))
	longLived := make(maxDepth)
	for depth := 4; depth <= maxDepth; depth += 2 {
		iterations := 1 << (maxDepth - depth + 4)
		for i := 0; i < iterations; i++ {
			total += int64(check(make(depth)))
		}
	}
	total += int64(check(longLived))
	fmt.Println(total)
}

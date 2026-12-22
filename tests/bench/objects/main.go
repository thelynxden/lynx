package main

import "fmt"

type Shape interface {
	Area() float64
}

type Square struct{ side float64 }
type Circle struct{ radius float64 }

func (s *Square) Area() float64 { return s.side * s.side }
func (c *Circle) Area() float64 { return 3.0 * c.radius * c.radius }

var sink Shape

func main() {
	total := 0.0
	for i := 0; i < 10000000; i++ {
		var shape Shape
		if i%2 == 0 {
			shape = &Square{side: float64(i % 10)}
		} else {
			shape = &Circle{radius: float64(i % 7)}
		}
		// Kept visible to the heap, so each shape is allocated like in the other languages.
		sink = shape
		total += shape.Area()
	}
	fmt.Println(int64(total))
}

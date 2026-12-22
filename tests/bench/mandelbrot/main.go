package main

import "fmt"

func main() {
	size := 2500
	inside := 0
	for y := 0; y < size; y++ {
		for x := 0; x < size; x++ {
			cr := 2.0*float64(x)/float64(size) - 1.5
			ci := 2.0*float64(y)/float64(size) - 1.0
			zr, zi := 0.0, 0.0
			i := 0
			for i < 50 && zr*zr+zi*zi <= 4.0 {
				t := zr*zr - zi*zi + cr
				zi = 2.0*zr*zi + ci
				zr = t
				i++
			}
			if i == 50 {
				inside++
			}
		}
	}
	fmt.Println(inside)
}

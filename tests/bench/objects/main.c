#include <stdio.h>
#include <stdlib.h>

/* An interface as a table of function pointers; each shape is allocated and freed. */
typedef struct Shape {
    double (*area)(const struct Shape *);
} Shape;

typedef struct { Shape base; double side; } Square;
typedef struct { Shape base; double radius; } Circle;

static double square_area(const Shape *s) { double d = ((const Square *)s)->side; return d * d; }
static double circle_area(const Shape *s) { double r = ((const Circle *)s)->radius; return 3.0 * r * r; }

int main(void) {
    double total = 0.0;
    for (int i = 0; i < 10000000; i++) {
        Shape *shape;
        if (i % 2 == 0) {
            Square *q = malloc(sizeof *q);
            q->base.area = square_area;
            q->side = i % 10;
            shape = &q->base;
        } else {
            Circle *c = malloc(sizeof *c);
            c->base.area = circle_area;
            c->radius = i % 7;
            shape = &c->base;
        }
        total += shape->area(shape);
        free(shape);
    }
    printf("%lld\n", (long long)total);
    return 0;
}

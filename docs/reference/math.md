# lynx:math

Everything is a static member of one class, [Math](/std/math/Math), so its names never get mixed up with yours. Angles are in radians.

## Math

You do not make a `Math`: call its functions on the class.

```java
import { Math } from "lynx:math";

double radius = 2.0;
println(Math.PI * Math.pow(radius, 2.0));
println(Math.max(3, 8));
```

```output
12.566370614359172
8
```

## Math.abs

For the smallest `integer` or `long`, there is no positive number of the same type.

```java
import { Math } from "lynx:math";

println(Math.abs(-5));
println(Math.abs(2.5));
```

```output
5
2.5
```

## Math.min

```java
import { Math } from "lynx:math";

println(Math.min(3, 8));
println(Math.min(-1.5, 0.0));
```

```output
3
-1.5
```

## Math.max

```java
import { Math } from "lynx:math";

integer highest = 0;
for (integer score : [12, 40, 31])
{
    highest = Math.max(highest, score);
}
println(highest);
```

```output
40
```

## Math.clamp

It keeps a value inside a range: a volume between 0 and 100, a position on the screen.

```java
import { Math } from "lynx:math";

println(Math.clamp(130, 0, 100));
println(Math.clamp(-4, 0, 100));
println(Math.clamp(0.5, 0.0, 1.0));
```

```output
100
0
0.5
```

## Math.sqrt

The square root of a negative number is `NaN`, not an exception.

```java
import { Math } from "lynx:math";

println(Math.sqrt(144.0));
println(Math.sqrt(3.0 * 3.0 + 4.0 * 4.0));
println(Math.sqrt(-1.0));
```

```output
12.0
5.0
NaN
```

## Math.pow

An exponent of 0.5 is a square root, and a negative one divides.

```java
import { Math } from "lynx:math";

println(Math.pow(2.0, 10.0));
println(Math.pow(2.0, -1.0));
```

```output
1024.0
0.5
```

## Math.sin

To use degrees, multiply them by `Math.PI / 180.0` first.

```java
import { Math } from "lynx:math";

double degrees = 30.0;
double sine = Math.sin(degrees * Math.PI / 180.0);
println(Math.round(sine * 1000.0) / 1000.0);
```

```output
0.5
```

## Math.cos

```java
import { Math } from "lynx:math";

println(Math.cos(0.0));
println(Math.cos(Math.PI));
```

```output
1.0
-1.0
```

## Math.tan

```java
import { Math } from "lynx:math";

println(Math.tan(0.0));
println(Math.round(Math.tan(Math.PI / 4.0)));
```

```output
0.0
1.0
```

## Math.asin

The opposite of [sin](/std/math/Math/sin), for values from -1 to 1. Anything else gives `NaN`.

```java
import { Math } from "lynx:math";

println(Math.asin(0.0));
println(Math.asin(2.0));
```

```output
0.0
NaN
```

## Math.acos

The opposite of [cos](/std/math/Math/cos), for values from -1 to 1. Anything else gives `NaN`.

```java
import { Math } from "lynx:math";

println(Math.acos(1.0));
println(Math.acos(-1.0) == Math.PI);
```

```output
0.0
true
```

## Math.atan

For the direction of a point, [atan2](/std/math/Math/atan2) is better: it knows all four quarters.

```java
import { Math } from "lynx:math";

println(Math.atan(1.0) * 4.0 == Math.PI);
```

```output
true
```

## Math.atan2

`y` comes first. It works when `x` is 0, too.

```java
import { Math } from "lynx:math";

double angle = Math.atan2(1.0, 0.0);
println(angle * 180.0 / Math.PI);
println(Math.atan2(0.0, -1.0) * 180.0 / Math.PI);
```

```output
90.0
180.0
```

## Math.exp

The opposite of [log](/std/math/Math/log).

```java
import { Math } from "lynx:math";

println(Math.exp(0.0));
println(Math.exp(1.0) == Math.E);
```

```output
1.0
true
```

## Math.log

This is the natural logarithm, with base `Math.E`. Divide by the logarithm of another base to use that one. The logarithm of 0 is `-Infinity`.

```java
import { Math } from "lynx:math";

println(Math.log(Math.E));
println(Math.round(Math.log(1024.0) / Math.log(2.0)));
println(Math.log(0.0));
```

```output
1.0
10.0
-Infinity
```

## Math.log10

```java
import { Math } from "lynx:math";

println(Math.log10(1000.0));
```

```output
3.0
```

## Math.floor

Down means toward minus infinity, so -1.5 becomes -2. The result is still a `double`; `as integer` turns it into an `integer`.

```java
import { Math } from "lynx:math";

println(Math.floor(2.9));
println(Math.floor(-1.5));
println(Math.floor(7.0 / 2.0) as integer);
```

```output
2.0
-2.0
3
```

## Math.ceil

Right for questions such as how many pages a list needs.

```java
import { Math } from "lynx:math";

integer items = 41;
double pages = Math.ceil(items / 10.0);
println(pages as integer);
```

```output
5
```

## Math.round

Halves go away from zero. For a number of decimals, use [formatFixed](/std/strings/formatFixed), or multiply, round, and divide.

```java
import { Math } from "lynx:math";

println(Math.round(2.5));
println(Math.round(-2.5));
println(Math.round(3.14159 * 100.0) / 100.0);
```

```output
3.0
-3.0
3.14
```

## Math.isNaN

`NaN` is not equal to anything, not even to itself, so `==` cannot find it.

```java
import { Math } from "lynx:math";

double result = Math.sqrt(-1.0);
println(result == result);
println(Math.isNaN(result));
```

```output
false
true
```

## Math.isInfinite

```java
import { Math } from "lynx:math";

println(Math.isInfinite(1.0 / 0.0));
println(Math.isInfinite(1.0));
```

```output
true
false
```

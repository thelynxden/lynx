# lynx:testing

Tests are functions with [@Test](/std/testing/Test) in files that end in `_test.lynx`. `den test` finds them, runs them, and reports each one. A test passes when it does not throw.

```sh
den test
den test adds
```

The second command runs only the tests with `adds` in their name.

## Test

A test has no parameters. It can be `async`.

```java no-run
import { Test, assertEquals } from "lynx:testing";

@Test
void addsNumbers()
{
    assertEquals(4, 2 + 2);
}

void main()
{
    addsNumbers();
}
```

## AssertionException

Every check in this module throws it. Throw one yourself, or call [fail](/std/testing/fail), for a check that is not here.

```java
import { assertTrue, AssertionException } from "lynx:testing";

try
{
    assertTrue(1 > 2);
}
catch (AssertionException error)
{
    println(error.message);
}
```

```output
expected true, but it was false
```

## fail

For a place that a test should never reach.

```java
import { fail, AssertionException } from "lynx:testing";

try
{
    fail("the list should not be empty");
}
catch (AssertionException error)
{
    println(error.message);
}
```

```output
the list should not be empty
```

## assertTrue

Give a message when the condition alone does not say what went wrong. For equal values, [assertEquals](/std/testing/assertEquals) shows both of them.

```java
import { assertTrue, AssertionException } from "lynx:testing";

integer age = 15;
try
{
    assertTrue(age >= 18, "too young: " + age);
}
catch (AssertionException error)
{
    println(error.message);
}
```

```output
too young: 15
```

## assertFalse

```java
import { assertFalse } from "lynx:testing";

assertFalse("lynx".isEmpty());
println("passed");
```

```output
passed
```

## assertEquals

The expected value comes first. Two objects are equal when their class says so with `equals()`.

```java
import { assertEquals, AssertionException } from "lynx:testing";

assertEquals("LYNX", "lynx".toUpperCase());
try
{
    assertEquals(5, 2 + 2);
}
catch (AssertionException error)
{
    println(error.message);
}
```

```output
expected: 5, actual: 4
```

## assertNotEquals

```java
import { assertNotEquals, AssertionException } from "lynx:testing";

assertNotEquals("a", "b");
try
{
    assertNotEquals(0, 0);
}
catch (AssertionException error)
{
    println(error.message);
}
```

```output
expected anything but 0
```

## assertNull

```java
import { assertNull } from "lynx:testing";
import { Map } from "lynx:collections";

assertNull(new Map<string, string>().get("missing"));
println("passed");
```

```output
passed
```

## assertThrows

It returns the exception, so a test can look at its message or its class.

```java
import { assertEquals, assertThrows, assertTrue } from "lynx:testing";
import { parseInteger, FormatException } from "lynx:strings";

Exception error = assertThrows(() -> parseInteger("x"));
assertTrue(error is FormatException);
println(error.message);
```

```output
`x` is not a whole number that fits in a long
```

## TestRunner

`den test` writes a program with one. Use it yourself to run tests without Den.

```java
import { TestRunner, assertEquals } from "lynx:testing";

TestRunner runner = new TestRunner();
runner.run("adds", () -> assertEquals(4, 2 + 2));
runner.run("divides", () -> assertEquals(3, 7 / 2));
println("exit code " + runner.finish());
```

```output
PASS adds
PASS divides
2 tests, 2 passed, 0 failed
exit code 0
```

## TestRunner.run

A failing test does not stop the ones after it.

```java
import { TestRunner, fail } from "lynx:testing";

TestRunner runner = new TestRunner();
runner.run("breaks", () -> fail("not yet"));
runner.run("works", () -> println("running"));
```

```output
FAIL breaks: AssertionException: not yet
running
PASS works
```

## TestRunner.finish

```java
import { TestRunner } from "lynx:testing";

TestRunner runner = new TestRunner();
runner.run("nothing", () -> println("ok"));
integer code = runner.finish();
println(code);
```

```output
ok
PASS nothing
1 tests, 1 passed, 0 failed
0
```

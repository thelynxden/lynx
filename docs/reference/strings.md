# lynx:strings

Building, splitting, padding, formatting, and parsing text. What every string can do by itself, such as `trim()` and `contains()`, is on the page about [string](/std/core/string).

| You want | Use |
|---|---|
| Put many pieces together | [StringBuilder](/std/strings/StringBuilder), [join](/std/strings/join) |
| Take text apart | [split](/std/strings/split) |
| Fill in a template | [format](/std/strings/format) |
| Line text up | [padLeft](/std/strings/padLeft), [padRight](/std/strings/padRight) |
| Turn text into a number | [parseInteger](/std/strings/parseInteger), [tryParseInteger](/std/strings/tryParseInteger) |
| Show a number with two decimals | [formatFixed](/std/strings/formatFixed) |

## FormatException

The parse functions and [format](/std/strings/format) throw it. When bad input is normal, such as something a person typed, [tryParseInteger](/std/strings/tryParseInteger) and [tryParseDouble](/std/strings/tryParseDouble) return null instead.

```java
import { FormatException, parseInteger } from "lynx:strings";

try
{
    parseInteger("twelve");
}
catch (FormatException error)
{
    println(error.message);
}
```

```output
`twelve` is not a whole number that fits in a long
```

## StringBuilder

Strings never change, so `text = text + piece` in a loop copies the whole text every time. A builder keeps the pieces and copies them once, at the end. For a few pieces in one expression, `+` is fine.

```java
import { StringBuilder } from "lynx:strings";

StringBuilder list = new StringBuilder();
for (integer i = 1; i <= 3; i++)
{
    list.append(i).append(". step").appendLine("");
}
print(list.toString());
```

```output
1. step
2. step
3. step
```

## StringBuilder.append

It takes a value of any type.

```java
import { StringBuilder } from "lynx:strings";

StringBuilder text = new StringBuilder();
text.append("x = ").append(4).append(", ok = ").append(true);
println(text.toString());
```

```output
x = 4, ok = true
```

## StringBuilder.appendLine

The line break is `\n` on every system.

```java
import { StringBuilder } from "lynx:strings";

StringBuilder poem = new StringBuilder();
poem.appendLine("Roses are red");
poem.appendLine("Violets are blue");
print(poem.toString());
```

```output
Roses are red
Violets are blue
```

## StringBuilder.length

```java
import { StringBuilder } from "lynx:strings";

StringBuilder text = new StringBuilder();
text.append("four");
println(text.length());
```

```output
4
```

## StringBuilder.clear

Clear a builder to use it again.

```java
import { StringBuilder } from "lynx:strings";

StringBuilder line = new StringBuilder();
line.append("old");
line.clear();
line.append("new");
println(line.toString());
```

```output
new
```

## StringBuilder.toString

The builder can go on afterwards; the string that it returned does not change.

```java
import { StringBuilder } from "lynx:strings";

StringBuilder text = new StringBuilder();
text.append("a");
string before = text.toString();
text.append("b");
println(before + " " + text.toString());
```

```output
a ab
```

## join

The separator goes between the parts, not after the last one.

```java
import { join } from "lynx:strings";

println(join(["2026", "12", "28"], "-"));
println(join(["alone"], ", "));
```

```output
2026-12-28
alone
```

## split

Two separators next to each other give an empty string between them, so no information is lost and `join` with the same separator gives the text back. An empty separator splits the text into its characters.

```java
import { split } from "lynx:strings";

for (string part : split("red,green,,blue", ","))
{
    println("[" + part + "]");
}
println(split("abc", "").length());
```

```output
[red]
[green]
[]
[blue]
3
```

## replace

Every occurrence is replaced. The text is searched from the start, and replacements are not searched again.

```java
import { replace } from "lynx:strings";

println(replace("one fish two fish", "fish", "lynx"));
println(replace("a--b", "-", ""));
```

```output
one lynx two lynx
ab
```

## repeat

```java
import { repeat } from "lynx:strings";

println(repeat("=", 20));
println(repeat("ha", 3) + "!");
```

```output
====================
hahaha!
```

## padLeft

Numbers line up on the right with it. Text that is long enough already stays as it is. The width counts bytes, so characters outside ASCII count for more than one.

```java
import { padLeft } from "lynx:strings";

for (integer n : [5, 42, 1000])
{
    println(padLeft(n.toString(), 6, ' '));
}
println(padLeft("7", 3, '0'));
```

```output
     5
    42
  1000
007
```

## padRight

```java
import { padRight } from "lynx:strings";

println(padRight("Name", 10, '.') + "Ada");
println(padRight("Language", 10, '.') + "Lynx");
```

```output
Name......Ada
Language..Lynx
```

## reverse

It works on characters, so `é` stays whole.

```java
import { reverse } from "lynx:strings";

println(reverse("lynx"));
println(reverse("café"));
```

```output
xnyl
éfac
```

## fromChars

The opposite of [chars](/std/core/string/chars): change the characters, then make a string again.

```java
import { fromChars } from "lynx:strings";

character[] letters = "cat".chars();
letters[0] = 'b';
println(fromChars(letters));
```

```output
bat
```

## format

Each `{}` takes the next value. The number of values has to match, and other braces stay as they are.

```java
import { format, FormatException } from "lynx:strings";

println(format("{} has {} lives", ["A lynx", "9"]));
try
{
    format("{} and {}", ["one"]);
}
catch (FormatException error)
{
    println(error.message);
}
```

```output
A lynx has 9 lives
the template has 2 placeholders, but 1 values were given
```

## formatFixed

It rounds, and fills up with zeros: right for prices and tables. `toString()` shows as many digits as the number needs instead.

```java
import { formatFixed } from "lynx:strings";

println(formatFixed(3.14159, 2));
println(formatFixed(2.0, 2));
println(2.0);
```

```output
3.14
2.00
2.0
```

## parseInteger

The text is an optional sign and decimal digits, and nothing else: no spaces, no `1_000`, and no `0x10`. Use [trim](/std/core/string/trim) first for text that a person typed.

```java
import { parseInteger, FormatException } from "lynx:strings";

println(parseInteger("42") + 1);
println(parseInteger(" -7 ".trim()));
try
{
    parseInteger("3000000000");
}
catch (FormatException error)
{
    println(error.message);
}
```

```output
43
-7
`3000000000` is too large for an integer
```

## parseLong

For whole numbers that do not fit in an `integer`.

```java
import { parseLong } from "lynx:strings";

println(parseLong("3000000000") * 2L);
```

```output
6000000000
```

## parseDouble

It reads decimal numbers with an optional exponent.

```java
import { parseDouble } from "lynx:strings";

println(parseDouble("3.5") * 2.0);
println(parseDouble("-1.5e3"));
```

```output
7.0
-1500.0
```

## tryParseInteger

The one to use for input that can be wrong: `??` gives the value for that case.

```java
import { tryParseInteger } from "lynx:strings";

println(tryParseInteger("8080") ?? 80);
println(tryParseInteger("eighty") ?? 80);
```

```output
8080
80
```

## tryParseDouble

```java
import { tryParseDouble } from "lynx:strings";

double? price = tryParseDouble("4.99");
if (price != null)
{
    println(price * 2.0);
}
println(tryParseDouble("free") == null);
```

```output
9.98
true
```

## isDigit

It knows the ten digits `0` to `9`, not those of other scripts.

```java
import { isDigit } from "lynx:strings";

integer digits = 0;
for (character c : "Room 101".chars())
{
    if (isDigit(c))
    {
        digits++;
    }
}
println(digits);
```

```output
3
```

## isLetter

It knows `a` to `z` and `A` to `Z` for now: `é` is not a letter to it.

```java
import { isLetter } from "lynx:strings";

println(isLetter('x'));
println(isLetter('7'));
println(isLetter('é'));
```

```output
true
false
false
```

## isWhitespace

Spaces, tabs, and line breaks, as [trim](/std/core/string/trim) removes them.

```java
import { isWhitespace } from "lynx:strings";

println(isWhitespace(' '));
println(isWhitespace('\n'));
println(isWhitespace('_'));
```

```output
true
true
false
```

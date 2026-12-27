# lynx:json

Reading and writing JSON. [parse](/std/json/parse) turns text into a [JsonValue](/std/json/JsonValue), and [stringify](/std/json/stringify) turns one into text.

To turn your own classes into JSON without writing the code for each, see [annotation processors](/annotations).

| JSON | Class |
|---|---|
| `null` | [JsonNull](/std/json/JsonNull) |
| `true`, `false` | [JsonBoolean](/std/json/JsonBoolean) |
| `12.5` | [JsonNumber](/std/json/JsonNumber) |
| `"text"` | [JsonString](/std/json/JsonString) |
| `[1, 2]` | [JsonArray](/std/json/JsonArray) |
| `{"a": 1}` | [JsonObject](/std/json/JsonObject) |

## JsonException

The message says what is wrong and at which character.

```java
import { parse, JsonException } from "lynx:json";

try
{
    parse("[1, 2,]");
}
catch (JsonException error)
{
    println(error.message);
}
```

```output
unexpected character `]` at character 7
```

## JsonValue

What a value is comes out with `is`, or with a `switch` over the classes.

```java
import { parse, JsonArray, JsonNumber, JsonString, JsonValue } from "lynx:json";

string describe(JsonValue value)
{
    if (value is JsonString text)
    {
        return "the text " + text.value;
    }
    if (value is JsonNumber number)
    {
        return "the number " + number.value;
    }
    if (value is JsonArray array)
    {
        return "a list of " + array.size();
    }
    return "something else";
}

void main()
{
    println(describe(parse("\"hi\"")));
    println(describe(parse("[1, 2, 3]")));
    println(describe(parse("4.5")));
}
```

```output
the text hi
a list of 3
the number 4.5
```

## JsonValue.isNull

JSON's `null` is a value of its own. A missing member of an object is something else: [get](/std/json/JsonObject/get) returns Lynx's null for that.

```java
import { parse } from "lynx:json";

println(parse("null").isNull());
println(parse("0").isNull());
```

```output
true
false
```

## JsonValue.toString

The same text as [stringify](/std/json/stringify), without spaces.

```java
import { parse } from "lynx:json";

println(parse("{ \"a\" : [ 1, 2 ] }"));
```

```output
{"a":[1,2]}
```

## JsonValue.write

`toString()` uses it. Call it yourself to put several values into one text without making a string for each.

```java
import { parse } from "lynx:json";
import { StringBuilder } from "lynx:strings";

StringBuilder lines = new StringBuilder();
parse("[1]").write(lines);
lines.appendLine("");
parse("[2]").write(lines);
println(lines.toString());
```

```output
[1]
[2]
```

## JsonNull

```java
import { JsonNull, JsonObject } from "lynx:json";

println(new JsonObject().put("middleName", new JsonNull()));
```

```output
{"middleName":null}
```

## JsonBoolean

```java
import { parse, JsonBoolean } from "lynx:json";

if (parse("true") is JsonBoolean answer)
{
    println(answer.value ? "yes" : "no");
}
```

```output
yes
```

## JsonNumber

JSON has one kind of number, so `value` is a `double`. Whole numbers are written without `.0`. Beyond 2 to the power of 53, a `double` cannot hold every whole number: keep long identifiers in strings.

```java
import { parse, JsonNumber } from "lynx:json";

println(new JsonNumber(3.0));
if (parse("41") is JsonNumber number)
{
    println((number.value as integer) + 1);
}
```

```output
3
42
```

## JsonString

`value` is the plain text. Quotes and line breaks are escaped when it is written.

```java
import { JsonString } from "lynx:json";

JsonString text = new JsonString("say \"hi\"\n");
println(text.value.length());
println(text);
```

```output
9
"say \"hi\"\n"
```

## JsonArray

It can be looped over, and changed.

```java
import { parse, JsonArray } from "lynx:json";

if (parse("[1, \"two\", null]") is JsonArray items)
{
    for (var item : items)
    {
        println(item);
    }
}
```

```output
1
"two"
null
```

## JsonArray.add

It returns the array, so calls can follow each other.

```java
import { JsonArray, JsonNumber, JsonString } from "lynx:json";

println(new JsonArray().add(new JsonNumber(1.0)).add(new JsonString("two")));
```

```output
[1,"two"]
```

## JsonArray.get

```java
import { JsonArray, JsonString } from "lynx:json";

JsonArray names = new JsonArray().add(new JsonString("Ada"));
println(names.get(0));
```

```output
"Ada"
```

## JsonArray.size

```java
import { JsonArray, JsonNull } from "lynx:json";

println(new JsonArray().add(new JsonNull()).size());
```

```output
1
```

## JsonArray.iterator

A for-each loop calls it for you.

```java
import { JsonArray, JsonNumber, JsonValue } from "lynx:json";

double total = 0.0;
JsonArray prices = new JsonArray().add(new JsonNumber(1.5)).add(new JsonNumber(2.0));
for (JsonValue price : prices)
{
    if (price is JsonNumber number)
    {
        total += number.value;
    }
}
println(total);
```

```output
3.5
```

## JsonObject

Members keep the order in which they were added.

```java
import { JsonArray, JsonNumber, JsonObject, JsonString } from "lynx:json";

JsonObject user = new JsonObject()
    .put("name", new JsonString("Ada"))
    .put("born", new JsonNumber(1815.0))
    .put("tags", new JsonArray().add(new JsonString("math")));
println(user);
```

```output
{"name":"Ada","born":1815,"tags":["math"]}
```

## JsonObject.put

A name that is there already gets the new value.

```java
import { JsonObject, JsonNumber } from "lynx:json";

JsonObject counter = new JsonObject().put("count", new JsonNumber(1.0));
counter.put("count", new JsonNumber(2.0));
println(counter);
```

```output
{"count":2}
```

## JsonObject.get

It returns null when there is no such member, so `?.` and `??` help to go deeper.

```java
import { parse, JsonObject, JsonString } from "lynx:json";

string cityOf(JsonObject person)
{
    if (person.get("address") is JsonObject address && address.get("city") is JsonString city)
    {
        return city.value;
    }
    return "unknown";
}

void main()
{
    if (parse("{\"address\": {\"city\": \"Oslo\"}}") is JsonObject person)
    {
        println(cityOf(person));
        println(cityOf(new JsonObject()));
    }
}
```

```output
Oslo
unknown
```

## JsonObject.has

It is `true` also for a member whose value is JSON's `null`.

```java
import { JsonNull, JsonObject } from "lynx:json";

JsonObject user = new JsonObject().put("email", new JsonNull());
println(user.has("email"));
println(user.has("phone"));
```

```output
true
false
```

## JsonObject.names

```java
import { JsonNumber, JsonObject } from "lynx:json";

JsonObject point = new JsonObject().put("x", new JsonNumber(1.0)).put("y", new JsonNumber(2.0));
for (string name : point.names())
{
    println(name + " = " + point.get(name));
}
```

```output
x = 1
y = 2
```

## JsonObject.size

```java
import { JsonObject } from "lynx:json";

println(new JsonObject().size());
```

```output
0
```

## parse

It accepts exactly what the JSON standard (RFC 8259) does: no comments, no trailing commas, and double quotes only.

```java
import { parse, JsonObject } from "lynx:json";

if (parse("{\"name\": \"lynx\", \"legs\": 4}") is JsonObject animal)
{
    println(animal.get("name"));
    println(animal.get("legs"));
}
```

```output
"lynx"
4
```

## stringify

The text has no spaces between its parts. Numbers that JSON does not have, `NaN` and the infinities, cannot be written.

```java
import { stringify, JsonArray, JsonNumber } from "lynx:json";

println(stringify(new JsonArray().add(new JsonNumber(1.0)).add(new JsonNumber(2.5))));
```

```output
[1,2.5]
```

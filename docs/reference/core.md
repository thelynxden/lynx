# lynx:core

What every Lynx program sees without importing it: printing, exceptions, the interfaces that loops and lambdas use, tasks, and the annotations the compiler knows. The methods of built-in types such as `string` are here too.

## string

Text. A string never changes: its methods return new ones. `==` compares what is in two strings, and `+` puts strings together, converting other values with `toString()`.

Strings are stored as UTF-8, and lengths and positions count bytes. ASCII characters take one byte, others two to four. [chars](/std/core/string/chars) gives whole characters. More functions for text are in [lynx:strings](/std/strings).

```java
string name = "lynx";
println("Hello, " + name + "! You are " + 5 + ".");
println(name == "ly" + "nx");
println("café".length() + " bytes, " + "café".chars().length() + " characters");
```

```output
Hello, lynx! You are 5.
true
5 bytes, 4 characters
```

## string.length

```declare
integer length()
@return the length in bytes
```

```java
println("lynx".length());
println("é".length());
```

```output
4
2
```

## string.isEmpty

```declare
boolean isEmpty()
@return `true` when the string has no characters
```

A string of spaces is not empty; `text.trim().isEmpty()` finds those too.

```java
println("".isEmpty());
println("  ".isEmpty());
println("  ".trim().isEmpty());
```

```output
true
false
true
```

## string.trim

```declare
string trim()
@return the text without spaces, tabs, and line breaks at its start and end
```

What is between the words stays.

```java
println("[" + "  two  words \n".trim() + "]");
```

```output
[two  words]
```

## string.toUpperCase

```declare
string toUpperCase()
@return the text with `a` to `z` in upper case
```

Only ASCII letters change for now, so `é` stays as it is.

```java
println("lynx".toUpperCase());
println("café".toUpperCase());
```

```output
LYNX
CAFé
```

## string.toLowerCase

```declare
string toLowerCase()
@return the text with `A` to `Z` in lower case
```

Convert both sides to compare without regard to case:

```java
string typed = "YES";
println(typed.toLowerCase() == "yes");
```

```output
true
```

## string.contains

```declare
boolean contains(string text)
@param text what to look for
@return `true` when `text` is somewhere in the string
```

```java
println("wildcat".contains("cat"));
println("wildcat".contains("dog"));
```

```output
true
false
```

## string.startsWith

```declare
boolean startsWith(string prefix)
@param prefix the start to check for
@return `true` when the string starts with `prefix`
```

```java
println("https://lynxlang.dev".startsWith("https://"));
```

```output
true
```

## string.endsWith

```declare
boolean endsWith(string suffix)
@param suffix the end to check for
@return `true` when the string ends with `suffix`
```

```java
println("main.lynx".endsWith(".lynx"));
```

```output
true
```

## string.indexOf

```declare
integer indexOf(string text)
@param text what to look for
@return the position of its first byte, or -1 when it is not there
```

With [substring](/std/core/string/substring), it cuts text at a separator:

```java
string setting = "color=blue";
integer at = setting.indexOf("=");
println(setting.substring(0, at));
println(setting.substring(at + 1, setting.length()));
println(setting.indexOf("?"));
```

```output
color
blue
-1
```

## string.substring

```declare
string substring(integer start, integer end)
@param start the position of the first byte to take
@param end the position after the last one
@return the text from `start` up to, and not including, `end`
@throws IndexOutOfBoundsException when a position is outside the string, `start` is after `end`, or a position is inside a character of several bytes
```

```java
string word = "wildcat";
println(word.substring(0, 4));
println(word.substring(4, word.length()));
try
{
    word.substring(0, 100);
}
catch (IndexOutOfBoundsException error)
{
    println("too far");
}
```

```output
wild
cat
too far
```

## string.chars

```declare
character[] chars()
@return the string's characters, in order
```

Use it to look at a string one character at a time. [fromChars](/std/strings/fromChars) makes a string of characters again.

```java
integer vowels = 0;
for (character c : "programming".chars())
{
    if ("aeiou".contains(c.toString()))
    {
        vowels++;
    }
}
println(vowels);
```

```output
3
```

## string.compareTo

```declare
integer compareTo(string other)
@param other the string to compare with
@return -1 when this string comes first, 1 when `other` does, and 0 when they are equal
```

It compares byte by byte, so every capital letter comes before every small one. The operators `<` and `>` are for numbers.

```java
println("apple".compareTo("banana"));
println("b".compareTo("a"));
println("Zebra".compareTo("apple"));
```

```output
-1
1
-1
```

## integer

The whole number type to use unless there is a reason for another: 32 bits, from -2147483648 to 2147483647. `long` has 64 bits, `short` 16, and `byte` 8, and `uinteger`, `ulong`, `ushort`, and `ubyte` have no negative numbers. All of them have the methods on this page.

In a debug build, a result that does not fit throws an [OverflowException](/std/core/OverflowException). In a release build it wraps around. The methods below say what should happen, and do it in both.

```java
integer count = 3;
long large = 3000000000L;
println(count + 1);
println(large * 2L);
println(7 / 2);
println(7 % 2);
```

```output
4
6000000000
3
1
```

## integer.compareTo

```declare
integer compareTo(integer other)
@param other the number to compare with
@return -1 when this number is smaller, 1 when it is larger, and 0 when they are equal
```

Numbers and characters all have it. It is what a `compareTo` of your own usually calls.

```java
println((3).compareTo(5));
println((5).compareTo(5));
println((2.5).compareTo(1.0));
```

```output
-1
0
1
```

## integer.wrappingAdd

```declare
integer wrappingAdd(integer other)
integer wrappingSub(integer other)
integer wrappingMul(integer other)
@param other the other number
@return the result, which starts again at the other end of the type when it does not fit
```

For hashes, checksums, and random numbers, where wrapping around is what you want.

```java
integer largest = 2147483647;
println(largest.wrappingAdd(1));
integer hash = 17;
for (character c : "lynx".chars())
{
    hash = hash.wrappingMul(31).wrappingAdd(c.hashCode());
}
println(hash);
```

```output
-2147483648
19037096
```

## integer.checkedAdd

```declare
integer? checkedAdd(integer other)
integer? checkedSub(integer other)
integer? checkedMul(integer other)
@param other the other number
@return the result, or null when it does not fit in the type
```

The compiler makes you handle the null, so the overflow cannot be forgotten.

```java
integer price = 2000000000;
integer? total = price.checkedMul(2);
println(total == null ? "too much" : "fine");
println((2).checkedAdd(3) ?? 0);
```

```output
too much
5
```

## integer.saturatingAdd

```declare
integer saturatingAdd(integer other)
integer saturatingSub(integer other)
integer saturatingMul(integer other)
@param other the other number
@return the result, or the type's largest or smallest number when it goes past that
```

For levels and meters that should stop at their end.

```java
integer largest = 2147483647;
println(largest.saturatingAdd(10));
println((-2147483647).saturatingSub(10));
```

```output
2147483647
-2147483648
```

## array

A fixed number of values of one type, written `integer[]` or `string[]`. Positions start at 0, and using one outside the array throws an [IndexOutOfBoundsException](/std/core/IndexOutOfBoundsException). For a number of values that changes, use a [List](/std/collections/List).

```java
integer[] primes = [2, 3, 5];
primes[0] = 7;
for (integer prime : primes)
{
    println(prime);
}
boolean[] flags = new boolean[4];
println(flags[3]);
```

```output
7
3
5
false
```

## array.length

```declare
integer length()
@return the number of values
```

It is a method, with parentheses.

```java
string[] days = ["Mon", "Tue", "Wed"];
println(days.length());
println(days[days.length() - 1]);
```

```output
3
Wed
```

## enum

Every enum you declare has these methods, on the type or on its values.

```java
enum Direction
{
    NORTH,
    SOUTH
}

void main()
{
    Direction way = Direction.SOUTH;
    println(way);
    println(way == Direction.SOUTH);
}
```

```output
SOUTH
true
```

## enum.values

```declare
static T[] values()
@return every constant, in the order of their declaration
```

It is called on the type. Use it to list the choices, or to find one by name.

```java
enum Color
{
    RED,
    GREEN,
    BLUE
}

void main()
{
    for (Color color : Color.values())
    {
        println(color.ordinal() + " " + color.name());
    }
}
```

```output
0 RED
1 GREEN
2 BLUE
```

## enum.name

```declare
string name()
@return the constant's name, as it is written in the code
```

```java
enum Level
{
    LOW,
    HIGH
}

void main()
{
    println(Level.HIGH.name().toLowerCase());
}
```

```output
high
```

## enum.ordinal

```declare
integer ordinal()
@return the constant's position in the declaration, starting at 0
```

It changes when constants are added or moved, so do not save it in files. Save the [name](/std/core/enum/name).

```java
enum Size
{
    SMALL,
    LARGE
}

void main()
{
    println(Size.LARGE.ordinal());
}
```

```output
1
```

## Object

```declare
class Object
```

The class above every other class. A variable of type `Object` can hold any object, and `is` finds out what it really is. Numbers, arrays, and structs are not objects, but have the same three methods.

```java
class Point
{
    public integer x = 1;
}

void describe(Object thing)
{
    if (thing is Point point)
    {
        println("a point at " + point.x);
    }
    else
    {
        println("something else");
    }
}

void main()
{
    describe(new Point());
    describe(new Exception("no"));
}
```

```output
a point at 1
something else
```

## Object.toString

```declare
string toString()
@return the value as text
```

`println` and `+` call it for you. A class of your own overrides it to say something useful; a struct shows its fields without any work.

```java
class User
{
    private string name;

    public User(string name)
    {
        this.name = name;
    }

    @Override
    public string toString()
    {
        return "User " + name;
    }
}

struct Point
{
    integer x;
    integer y;
}

void main()
{
    println(new User("Ada"));
    println(Point { x: 1, y: 2 });
    println("total: " + (12).toString());
}
```

```output
User Ada
Point { x: 1, y: 2 }
total: 12
```

## Object.equals

```declare
boolean equals(Object? other)
@param other the value to compare with
@return `true` when they are equal
```

Two objects are equal only when they are the same one, unless their class overrides `equals`. A class that does has to override [hashCode](/std/core/Object/hashCode) too, or maps and sets will not find its objects. For other values it is the same as `==`.

```java
class Tag
{
    private string name;

    public Tag(string name)
    {
        this.name = name;
    }

    @Override
    public boolean equals(Object? other)
    {
        return other is Tag tag && tag.name == name;
    }

    @Override
    public integer hashCode()
    {
        return name.hashCode();
    }
}

void main()
{
    println(new Tag("new").equals(new Tag("new")));
    println("a".equals("a"));
}
```

```output
true
true
```

## Object.hashCode

```declare
integer hashCode()
@return a number that is the same for equal values
```

[Map](/std/collections/Map) and [Set](/std/collections/Set) use it to find things quickly. Different values can have the same number, so it never proves that two are equal. Do not save it: it can change from one version of Lynx to the next.

```java
println("lynx".hashCode() == "lynx".hashCode());
println((42).hashCode() == (42).hashCode());
```

```output
true
true
```

## print

It takes a value of any type and prints its `toString()`.

```java
print("Loading");
for (integer i = 0; i < 3; i++)
{
    print(".");
}
println(" done");
```

```output
Loading... done
```

## println

Without a value, it prints an empty line. A value that is null prints as `null`.

```java
println("Hello");
println(1 + 2);
println();
string? nothing = null;
println(nothing);
```

```output
Hello
3

null
```

## Exception

Throw one with `throw`, and catch it with `try` and `catch`. An exception that nothing catches ends the program and prints its message with the functions that were running.

Make a class of your own for problems that callers should be able to tell apart. `cause` keeps the exception that led to this one.

```java
class ConfigException extends Exception
{
    public ConfigException(string message, Exception? cause)
    {
        super(message, cause);
    }
}

void load()
{
    try
    {
        throw new Exception("line 3 is broken");
    }
    catch (Exception error)
    {
        throw new ConfigException("cannot load the settings", error);
    }
}

void main()
{
    try
    {
        load();
    }
    catch (ConfigException error)
    {
        println(error.message);
        println("because " + (error.cause?.message ?? "of nothing"));
    }
}
```

```output
cannot load the settings
because line 3 is broken
```

## Exception.getStackTrace

Release builds can leave functions out of it, because the compiler merges them into their callers.

```java
void fail()
{
    throw new Exception("oops");
}

void main()
{
    try
    {
        fail();
    }
    catch (Exception error)
    {
        println(error.getStackTrace().contains("fail"));
    }
}
```

```output
true
```

## ArithmeticException

Dividing an integer by zero throws it. Dividing a `double` by zero does not: it gives `Infinity` or `NaN`.

```java
integer people = 0;
try
{
    println(10 / people);
}
catch (ArithmeticException error)
{
    println(error.message);
}
println(10.0 / 0.0);
```

```output
division by zero
Infinity
```

## OverflowException

Debug builds check integer arithmetic, and release builds do not. For arithmetic that behaves the same in both, use the methods of [integer](/std/core/integer).

```java
integer largest = 2147483647;
integer? next = largest.checkedAdd(1);
if (next == null)
{
    println("it does not fit");
}
```

```output
it does not fit
```

## NullException

`!!` throws it when the value is null after all. The compiler finds every other null, so this is the only way to get one in Lynx code. `??`, `?.`, and an `if` are safer.

```java
string? name = null;
try
{
    println(name!!.length());
}
catch (NullException error)
{
    println("there was no name");
}
```

```output
there was no name
```

## IndexOutOfBoundsException

```java
integer[] numbers = [1, 2, 3];
try
{
    println(numbers[3]);
}
catch (IndexOutOfBoundsException error)
{
    println(error.message);
}
```

```output
index 3 is out of range for an array of length 3
```

## CastException

`as` throws it when an object is not of the type. `is` asks first, and names the result.

```java
class Animal
{
}

class Cat extends Animal
{
}

class Dog extends Animal
{
}

void main()
{
    Animal animal = new Dog();
    try
    {
        Cat cat = animal as Cat;
    }
    catch (CastException error)
    {
        println("not a cat");
    }
    println(animal is Dog);
}
```

```output
not a cat
true
```

## InvalidStateException

Throw it from your own classes when something is called at the wrong time.

```java
class Door
{
    private boolean open = false;

    public void close()
    {
        if (!open)
        {
            throw new InvalidStateException("the door is closed already");
        }
        open = false;
    }
}

void main()
{
    try
    {
        new Door().close();
    }
    catch (InvalidStateException error)
    {
        println(error.message);
    }
}
```

```output
the door is closed already
```

## Comparable

[sort](/std/collections/sort) needs it, and generic code asks for it with `T extends Comparable<T>`. Numbers, characters, and strings have it already.

```java
T largest<T extends Comparable<T>>(T a, T b)
{
    return a.compareTo(b) >= 0 ? a : b;
}

void main()
{
    println(largest(3, 8));
    println(largest("apple", "banana"));
}
```

```output
8
banana
```

## Comparable.compareTo

Only the sign counts. Compare the most important part first, and go on to the next only when it is equal.

```java
class Version implements Comparable<Version>
{
    public integer major;
    public integer minor;

    public Version(integer major, integer minor)
    {
        this.major = major;
        this.minor = minor;
    }

    @Override
    public integer compareTo(Version other)
    {
        integer first = major.compareTo(other.major);
        return first != 0 ? first : minor.compareTo(other.minor);
    }
}

void main()
{
    println(new Version(1, 2).compareTo(new Version(1, 10)));
}
```

```output
-1
```

## Iterable

A for-each loop works with every `Iterable`: implement it, and your own class can be looped over.

```java
class Countdown implements Iterable<integer>
{
    private integer from;

    public Countdown(integer from)
    {
        this.from = from;
    }

    @Override
    public Iterator<integer> iterator()
    {
        return new CountdownIterator(from);
    }
}

class CountdownIterator implements Iterator<integer>
{
    private integer left;

    public CountdownIterator(integer from)
    {
        left = from;
    }

    @Override
    public boolean hasNext()
    {
        return left > 0;
    }

    @Override
    public integer next()
    {
        left--;
        return left + 1;
    }
}

void main()
{
    for (integer n : new Countdown(3))
    {
        println(n);
    }
}
```

```output
3
2
1
```

## Iterable.iterator

Return a new iterator each time, so that two loops over the same object do not disturb each other.

```java
import { List } from "lynx:collections";

void show(Iterable<string> values)
{
    Iterator<string> iterator = values.iterator();
    while (iterator.hasNext())
    {
        println(iterator.next());
    }
}

void main()
{
    List<string> names = new List<string>();
    names.add("Ada");
    show(names);
}
```

```output
Ada
```

## Iterator

It remembers how far it is. A for-each loop makes one, and asks it until there is nothing left.

```java
import { List } from "lynx:collections";

List<integer> numbers = new List<integer>();
numbers.add(1);
numbers.add(2);
Iterator<integer> iterator = numbers.iterator();
println(iterator.next() + iterator.next());
println(iterator.hasNext());
```

```output
3
false
```

## Iterator.hasNext

Asking does not move on, so it can be called more than once.

```java
import { List } from "lynx:collections";

Iterator<string> nothing = new List<string>().iterator();
println(nothing.hasNext());
```

```output
false
```

## Iterator.next

Call [hasNext](/std/core/Iterator/hasNext) first.

```java
import { List } from "lynx:collections";

List<string> names = new List<string>();
names.add("Ada");
Iterator<string> iterator = names.iterator();
if (iterator.hasNext())
{
    println(iterator.next());
}
```

```output
Ada
```

## Action

Code to run, as a value. A lambda without parameters and without a result becomes one.

```java
void twice(Action action)
{
    action.run();
    action.run();
}

void main()
{
    twice(() -> println("knock"));
}
```

```output
knock
knock
```

## Action.run

```java
Action greet = () -> println("hello");
greet.run();
```

```output
hello
```

## Function

It turns a value of one type into one of another. [List.map](/std/collections/List/map) takes one.

```java
Function<string, integer> length = (string text) -> text.length();
println(length.apply("lynx"));
```

```output
4
```

## Function.apply

```java
Function<integer, integer> square = (integer n) -> n * n;
println(square.apply(square.apply(3)));
```

```output
81
```

## Predicate

A question about a value, answered with `true` or `false`. [List.filter](/std/collections/List/filter) takes one.

```java
Predicate<integer> even = (integer n) -> n % 2 == 0;
println(even.test(4));
println(even.test(7));
```

```output
true
false
```

## Predicate.test

```java
Predicate<string> isShort = (string text) -> text.length() <= 3;
for (string word : ["lynx", "fox"])
{
    println(word + ": " + isShort.test(word));
}
```

```output
lynx: false
fox: true
```

## Supplier

It makes a value when somebody asks for it, which is useful for work that may not be needed.

```java
string describe(boolean detailed, Supplier<string> details)
{
    return detailed ? details.get() : "short";
}

void main()
{
    println(describe(false, () -> "a very long text"));
    println(describe(true, () -> "a very long text"));
}
```

```output
short
a very long text
```

## Supplier.get

```java
Supplier<integer> dice = () -> 4;
println(dice.get());
```

```output
4
```

## Consumer

It does something with a value and returns nothing.

```java
void each(string[] values, Consumer<string> consumer)
{
    for (string value : values)
    {
        consumer.accept(value);
    }
}

void main()
{
    each(["a", "b"], (string value) -> println("got " + value));
}
```

```output
got a
got b
```

## Consumer.accept

```java
Consumer<string> log = (string line) -> println("> " + line);
log.accept("started");
```

```output
> started
```

## Closeable

`try` with something `Closeable` in its parentheses closes it at the end of the block, also when the block throws or returns. Several are closed in the opposite order.

```java
class Connection implements Closeable
{
    public Connection()
    {
        println("open");
    }

    @Override
    public void close()
    {
        println("close");
    }
}

void main()
{
    try (Connection connection = new Connection())
    {
        println("work");
    }
}
```

```output
open
work
close
```

## Closeable.close

You rarely call it yourself; `try (...)` does.

```java
class Lamp implements Closeable
{
    @Override
    public void close()
    {
        println("off");
    }
}

void main()
{
    Lamp lamp = new Lamp();
    lamp.close();
}
```

```output
off
```

## Task

The result of an `async` function, now or later. `await` waits for it without stopping the rest of the program. Make a task yourself to turn something that calls back into something that can be awaited.

```java
import { delay } from "lynx:async";

async Task<integer> slowAnswer()
{
    await delay(10L);
    return 42;
}

async Task<void> main()
{
    Task<integer> answer = slowAnswer();
    println("asked");
    println(await answer);
}
```

```output
asked
42
```

## Task.isDone

It never waits.

```java
Task<string> letter = new Task<string>();
println(letter.isDone());
letter.complete("hello");
println(letter.isDone());
```

```output
false
true
```

## Task.isFailed

A failed task is done as well.

```java
Task<string> download = new Task<string>();
download.fail(new Exception("no connection"));
println(download.isFailed());
println(download.isDone());
```

```output
true
true
```

## Task.complete

A task finishes once. Finishing it again throws an [InvalidStateException](/std/core/InvalidStateException). The form without a value is for `Task<void>`.

```java
Task<integer> answer = new Task<integer>();
answer.complete(42);
println(answer.wait());
try
{
    answer.complete(43);
}
catch (InvalidStateException error)
{
    println(error.message);
}
```

```output
42
the task has already finished
```

## Task.fail

Whoever awaits the task gets the exception, as if they had called code that threw it.

```java
Task<integer> answer = new Task<integer>();
answer.fail(new Exception("nobody knows"));
try
{
    answer.wait();
}
catch (Exception error)
{
    println(error.message);
}
```

```output
nobody knows
```

## Task.wait

It is how code that is not `async` gets a task's value. Inside an `async` function, use `await`: `wait` would stop everything else that the function's thread does.

```java
import { delay } from "lynx:async";

async Task<string> fetch()
{
    await delay(5L);
    return "ready";
}

void main()
{
    println(fetch().wait());
}
```

```output
ready
```

## Override

It is required on every method that replaces one of a superclass or implements one of an interface. A misspelled name is an error then, not a new method that is never called.

```java
class Animal
{
    public string sound()
    {
        return "...";
    }
}

class Cat extends Animal
{
    @Override
    public string sound()
    {
        return "meow";
    }
}

void main()
{
    Animal animal = new Cat();
    println(animal.sound());
}
```

```output
meow
```

## Deprecated

Using something deprecated gives a warning with the message, and the program still compiles. Say in the message what to use instead.

```java
@Deprecated(message = "Use greetPerson instead", since = "1.2.0")
void greet()
{
    println("hello");
}

void greetPerson(string name)
{
    println("hello, " + name);
}

void main()
{
    greetPerson("Ada");
}
```

```output
hello, Ada
```

## Target

Without it, an annotation can be used on every kind of declaration. The kinds are the constants of [ElementType](/std/core/ElementType).

```java
@Target([ElementType.CLASS, ElementType.STRUCT])
annotation Entity
{
    string table();
}

@Entity(table = "users")
class User
{
}

void main()
{
    println("compiled");
}
```

```output
compiled
```

## ElementType

```java
@Target([ElementType.METHOD])
annotation Slow
{
}

class Report
{
    @Slow
    public void print()
    {
        println("printing");
    }
}

void main()
{
    new Report().print();
}
```

```output
printing
```

## Retention

`SOURCE` annotations are only for the compiler, and `METADATA` ones also for tools that read the compiled package. The values are the constants of [RetentionPolicy](/std/core/RetentionPolicy).

```java
@Retention(RetentionPolicy.SOURCE)
annotation Todo
{
    string value();
}

@Todo("make it faster")
void sortEverything()
{
}

void main()
{
    println("compiled");
}
```

```output
compiled
```

## RetentionPolicy

```java
@Retention(RetentionPolicy.METADATA)
annotation Since
{
    string value();
}

@Since("1.4")
void newFeature()
{
}

void main()
{
    println("compiled");
}
```

```output
compiled
```

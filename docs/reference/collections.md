# lynx:collections

Lists, maps, and sets that grow as you add to them. They hold values of one type, which you name in angle brackets: `List<string>`, `Map<string, integer>`.

| You want | Use |
|---|---|
| Values in order, reached by position | [List](/std/collections/List) |
| Values reached by a key | [Map](/std/collections/Map) |
| Each value at most once | [Set](/std/collections/Set) |

An array such as `integer[]` has a fixed length. Use a `List` when the number of values changes.

## List

Positions start at 0. Getting and setting an item by position, and adding one at the end, take the same time however long the list is. Inserting or removing at the start moves every item after it.

A list compares its items with `equals()`, so two different objects count as the same item only when their class says so.

```java
import { List } from "lynx:collections";

List<string> animals = new List<string>();
animals.add("lynx");
animals.add("fox");
animals.insert(1, "owl");
for (string animal : animals)
{
    println(animal);
}
println(animals);
```

```output
lynx
owl
fox
[lynx, owl, fox]
```

## List.size

The last item is at `size() - 1`.

```java
import { List } from "lynx:collections";

List<integer> numbers = new List<integer>();
println(numbers.size());
numbers.add(7);
println(numbers.size());
```

```output
0
1
```

## List.isEmpty

The same as `size() == 0`, and easier to read in a condition.

```java
import { List } from "lynx:collections";

List<string> queue = new List<string>();
if (queue.isEmpty())
{
    println("nothing to do");
}
```

```output
nothing to do
```

## List.add

The list makes room by itself. It does not check whether the item is there already; a [Set](/std/collections/Set) does.

```java
import { List } from "lynx:collections";

List<string> names = new List<string>();
names.add("Ada");
names.add("Linus");
names.add("Ada");
println(names);
```

```output
[Ada, Linus, Ada]
```

## List.addAll

`other` stays as it is. Later changes to one list do not affect the other.

```java
import { List } from "lynx:collections";

List<integer> first = new List<integer>();
first.add(1);
List<integer> second = new List<integer>();
second.add(2);
second.add(3);
first.addAll(second);
println(first);
println(second);
```

```output
[1, 2, 3]
[2, 3]
```

## List.insert

An index equal to `size()` adds at the end, so `insert(size(), item)` is the same as `add(item)`.

```java
import { List } from "lynx:collections";

List<string> steps = new List<string>();
steps.add("mix");
steps.add("bake");
steps.insert(0, "weigh");
println(steps);
```

```output
[weigh, mix, bake]
```

## List.get

Lists are not indexed with `[]`; that is for arrays.

```java
import { List } from "lynx:collections";

List<string> colors = new List<string>();
colors.add("red");
colors.add("blue");
println(colors.get(1));
try
{
    println(colors.get(2));
}
catch (IndexOutOfBoundsException error)
{
    println(error.message);
}
```

```output
blue
index 2 is out of range for a list of size 2
```

## List.set

The item must exist already: `set` does not make the list longer.

```java
import { List } from "lynx:collections";

List<integer> scores = new List<integer>();
scores.add(10);
scores.add(20);
scores.set(0, 15);
println(scores);
```

```output
[15, 20]
```

## List.removeAt

The items after it move one position down. To remove several while looping by position, go from the end to the start, so that the positions still to visit do not change.

```java
import { List } from "lynx:collections";

List<integer> numbers = new List<integer>();
for (integer i = 1; i <= 6; i++)
{
    numbers.add(i);
}
for (integer i = numbers.size() - 1; i >= 0; i--)
{
    if (numbers.get(i) % 2 == 0)
    {
        numbers.removeAt(i);
    }
}
println(numbers);
```

```output
[1, 3, 5]
```

## List.remove

Only the first equal item goes. In a `List<integer>`, `remove(3)` removes the number 3, and [removeAt](/std/collections/List/removeAt) removes by position.

```java
import { List } from "lynx:collections";

List<string> letters = new List<string>();
letters.add("a");
letters.add("b");
letters.add("a");
println(letters.remove("a"));
println(letters.remove("z"));
println(letters);
```

```output
true
false
[b, a]
```

## List.indexOf

It looks at one item after another from the start. For many lookups in a long list, a [Map](/std/collections/Map) or a [Set](/std/collections/Set) is faster.

```java
import { List } from "lynx:collections";

List<string> names = new List<string>();
names.add("Ada");
names.add("Linus");
println(names.indexOf("Linus"));
println(names.indexOf("Grace"));
```

```output
1
-1
```

## List.contains

The same as `indexOf(item) >= 0`.

```java
import { List } from "lynx:collections";

List<integer> primes = new List<integer>();
primes.add(2);
primes.add(3);
primes.add(5);
println(primes.contains(3));
println(primes.contains(4));
```

```output
true
false
```

## List.clear

```java
import { List } from "lynx:collections";

List<string> cart = new List<string>();
cart.add("bread");
cart.clear();
println(cart.size());
```

```output
0
```

## List.first

Check [isEmpty](/std/collections/List/isEmpty) before it when the list can be empty.

```java
import { List } from "lynx:collections";

List<string> queue = new List<string>();
queue.add("first in line");
queue.add("second in line");
println(queue.first());
```

```output
first in line
```

## List.last

With `add` and `removeAt(size() - 1)`, it makes a list a stack.

```java
import { List } from "lynx:collections";

List<string> pages = new List<string>();
pages.add("home");
pages.add("settings");
println(pages.last());
pages.removeAt(pages.size() - 1);
println(pages.last());
```

```output
settings
home
```

## List.filter

The result is a new list with the items in the same order. The original does not change.

```java
import { List } from "lynx:collections";

List<integer> ages = new List<integer>();
ages.add(12);
ages.add(34);
ages.add(17);
ages.add(60);
List<integer> adults = ages.filter((integer age) -> age >= 18);
println(adults);
```

```output
[34, 60]
```

## List.map

The result can have another type: here, words become their lengths.

```java
import { List } from "lynx:collections";

List<string> words = new List<string>();
words.add("to");
words.add("compile");
List<integer> lengths = words.map((string word) -> word.length());
println(lengths);
```

```output
[2, 7]
```

## List.iterator

A for-each loop calls it for you. Call it yourself to stop and go on later, or to walk through two lists together.

```java
import { List } from "lynx:collections";

List<string> names = new List<string>();
names.add("Ada");
names.add("Linus");
Iterator<string> next = names.iterator();
while (next.hasNext())
{
    println(next.next());
}
```

```output
Ada
Linus
```

## List.toString

```java
import { List } from "lynx:collections";

List<string> tags = new List<string>();
tags.add("fast");
tags.add("safe");
println("tags: " + tags);
```

```output
tags: [fast, safe]
```

## Map

Keys are found with `hashCode()` and compared with `equals()`. Strings, numbers, characters, enums, and structs work as keys as they are. A class works by identity unless it overrides both methods.

A map remembers the order in which its keys were first added, and [keys](/std/collections/Map/keys), [values](/std/collections/Map/values), and `toString()` use it.

```java
import { Map } from "lynx:collections";

Map<string, integer> stock = new Map<string, integer>();
stock.put("apples", 4);
stock.put("pears", 0);
stock.put("apples", 6);
for (string fruit : stock.keys())
{
    println(fruit + ": " + stock.getOrDefault(fruit, 0));
}
```

```output
apples: 6
pears: 0
```

## Map.size

```java
import { Map } from "lynx:collections";

Map<string, string> capitals = new Map<string, string>();
capitals.put("France", "Paris");
capitals.put("Japan", "Tokyo");
println(capitals.size());
```

```output
2
```

## Map.isEmpty

```java
import { Map } from "lynx:collections";

Map<string, string> settings = new Map<string, string>();
println(settings.isEmpty());
settings.put("theme", "dark");
println(settings.isEmpty());
```

```output
true
false
```

## Map.put

A key has one value: putting it again replaces the value, and the key keeps its place in the order.

```java
import { Map } from "lynx:collections";

Map<string, integer> scores = new Map<string, integer>();
scores.put("Ada", 1);
scores.put("Linus", 2);
scores.put("Ada", 3);
println(scores);
```

```output
{Ada: 3, Linus: 2}
```

## Map.get

The result can be null, so the compiler makes you handle a missing key. `??` gives a value for that case, and so does [getOrDefault](/std/collections/Map/getOrDefault).

```java
import { Map } from "lynx:collections";

Map<string, string> capitals = new Map<string, string>();
capitals.put("France", "Paris");
string? capital = capitals.get("France");
if (capital != null)
{
    println(capital.toUpperCase());
}
println(capitals.get("Atlantis") ?? "unknown");
```

```output
PARIS
unknown
```

## Map.getOrDefault

It does not add the key. Counting is the classic use:

```java
import { Map } from "lynx:collections";

Map<character, integer> counts = new Map<character, integer>();
for (character c : "banana".chars())
{
    counts.put(c, counts.getOrDefault(c, 0) + 1);
}
println(counts);
```

```output
{b: 1, a: 3, n: 2}
```

## Map.containsKey

Use it when a key's presence is what matters. To use the value too, [get](/std/collections/Map/get) and a null check look the key up only once.

```java
import { Map } from "lynx:collections";

Map<string, integer> ports = new Map<string, integer>();
ports.put("http", 80);
println(ports.containsKey("http"));
println(ports.containsKey("ftp"));
```

```output
true
false
```

## Map.remove

```java
import { Map } from "lynx:collections";

Map<string, integer> open = new Map<string, integer>();
open.put("a.txt", 1);
println(open.remove("a.txt"));
println(open.remove("a.txt"));
```

```output
true
false
```

## Map.clear

```java
import { Map } from "lynx:collections";

Map<string, integer> cache = new Map<string, integer>();
cache.put("answer", 42);
cache.clear();
println(cache.isEmpty());
```

```output
true
```

## Map.keys

The list is a copy, so you can change the map while you loop over it.

```java
import { Map } from "lynx:collections";

Map<string, integer> stock = new Map<string, integer>();
stock.put("apples", 0);
stock.put("pears", 3);
for (string fruit : stock.keys())
{
    if (stock.getOrDefault(fruit, 0) == 0)
    {
        stock.remove(fruit);
    }
}
println(stock);
```

```output
{pears: 3}
```

## Map.values

They come in the order of [keys](/std/collections/Map/keys). The list is a copy.

```java
import { Map } from "lynx:collections";

Map<string, integer> prices = new Map<string, integer>();
prices.put("tea", 3);
prices.put("cake", 5);
integer total = 0;
for (integer price : prices.values())
{
    total += price;
}
println(total);
```

```output
8
```

## Map.toString

```java
import { Map } from "lynx:collections";

Map<string, integer> point = new Map<string, integer>();
point.put("x", 1);
point.put("y", 2);
println(point);
```

```output
{x: 1, y: 2}
```

## Set

Items are found with `hashCode()` and compared with `equals()`, like the keys of a [Map](/std/collections/Map). Looking one up takes the same time however many there are. A for-each loop visits them in the order they were first added.

```java
import { Set } from "lynx:collections";

Set<string> visited = new Set<string>();
for (string page : ["home", "about", "home"])
{
    if (visited.add(page))
    {
        println("new: " + page);
    }
}
println(visited);
```

```output
new: home
new: about
{home, about}
```

## Set.size

```java
import { Set } from "lynx:collections";

Set<integer> seen = new Set<integer>();
seen.add(1);
seen.add(1);
println(seen.size());
```

```output
1
```

## Set.isEmpty

```java
import { Set } from "lynx:collections";

Set<string> errors = new Set<string>();
println(errors.isEmpty() ? "all good" : "there are errors");
```

```output
all good
```

## Set.add

The result saves a separate `contains` check:

```java
import { Set } from "lynx:collections";

Set<string> names = new Set<string>();
println(names.add("Ada"));
println(names.add("Ada"));
```

```output
true
false
```

## Set.contains

```java
import { Set } from "lynx:collections";

Set<string> allowed = new Set<string>();
allowed.add("admin");
allowed.add("editor");
println(allowed.contains("editor"));
println(allowed.contains("guest"));
```

```output
true
false
```

## Set.remove

```java
import { Set } from "lynx:collections";

Set<string> online = new Set<string>();
online.add("Ada");
println(online.remove("Ada"));
println(online.remove("Ada"));
```

```output
true
false
```

## Set.clear

```java
import { Set } from "lynx:collections";

Set<integer> chosen = new Set<integer>();
chosen.add(4);
chosen.clear();
println(chosen.size());
```

```output
0
```

## Set.iterator

A for-each loop calls it for you.

```java
import { Set } from "lynx:collections";

Set<string> letters = new Set<string>();
letters.add("b");
letters.add("a");
letters.add("b");
for (string letter : letters)
{
    println(letter);
}
```

```output
b
a
```

## Set.toString

```java
import { Set } from "lynx:collections";

Set<integer> dice = new Set<integer>();
dice.add(6);
dice.add(2);
println(dice);
```

```output
{6, 2}
```

## sort

It changes the list itself, from the smallest item to the largest. Items that compare as equal keep their order. Numbers, characters, and strings can be sorted as they are; strings compare byte by byte, so capitals come before small letters.

For your own types, implement [Comparable](/std/core/Comparable):

```java
import { List, sort } from "lynx:collections";

class Player implements Comparable<Player>
{
    public string name;
    public integer score;

    public Player(string name, integer score)
    {
        this.name = name;
        this.score = score;
    }

    @Override
    public integer compareTo(Player other)
    {
        return score.compareTo(other.score);
    }

    @Override
    public string toString()
    {
        return name + " " + score;
    }
}

void main()
{
    List<integer> numbers = new List<integer>();
    numbers.add(3);
    numbers.add(1);
    numbers.add(2);
    sort(numbers);
    println(numbers);

    List<Player> players = new List<Player>();
    players.add(new Player("Ada", 30));
    players.add(new Player("Linus", 20));
    sort(players);
    println(players);
}
```

```output
[1, 2, 3]
[Linus 20, Ada 30]
```

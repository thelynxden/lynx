# lynx:async

Waiting for time, and for several things at once. `async`, `await`, and [Task](/std/core/Task) are part of the language and need no import; the guide to [asynchronous programming](/asynchronous-programming) explains them.

## delay

Nothing is blocked: other tasks go on. `await` it, because a delay that nobody waits for has no effect on the code after it. To stop a whole thread instead, there is [Thread.sleep](/std/threading/Thread/sleep).

```java
import { delay } from "lynx:async";

async Task<void> say(string text, long after)
{
    await delay(after);
    println(text);
}

async Task<void> main()
{
    Task<void> slow = say("second", 40L);
    Task<void> fast = say("first", 5L);
    await slow;
    await fast;
}
```

```output
first
second
```

## all

The tasks run at the same time, so waiting for all of them takes as long as the slowest. The values are in the order of the list, not in the order in which the tasks finished.

```java
import { all, delay } from "lynx:async";
import { List } from "lynx:collections";

async Task<integer> doubled(integer n)
{
    await delay(20L - n);
    return n * 2;
}

async Task<void> main()
{
    List<Task<integer>> tasks = new List<Task<integer>>();
    for (integer i = 1; i <= 3; i++)
    {
        tasks.add(doubled(i));
    }
    println(await all(tasks));
}
```

```output
[2, 4, 6]
```

## Timer

The pause starts when the action has finished, so a slow action never overlaps with itself.

```java
import { delay, Timer } from "lynx:async";

class Clock
{
    public integer ticks = 0;
}

async Task<void> main()
{
    Clock clock = new Clock();
    Timer timer = Timer.every(5L, () ->
    {
        clock.ticks++;
        println("tick " + clock.ticks);
    });
    while (clock.ticks < 3)
    {
        await delay(1L);
    }
    timer.cancel();
    await timer.stopped();
}
```

```output
tick 1
tick 2
tick 3
```

## Timer.every

The first run comes after one pause, not at once.

```java
import { Timer } from "lynx:async";

async Task<void> main()
{
    Task<void> first = new Task<void>();
    Timer timer = Timer.every(20L, () -> first.complete());
    println("started");
    await first;
    println("first run");
    timer.cancel();
    await timer.stopped();
}
```

```output
started
first run
```

## Timer.cancel

An action can cancel its own timer.

```java
import { delay, Timer } from "lynx:async";

async Task<void> main()
{
    Timer timer = Timer.every(5L, () -> println("never seen"));
    timer.cancel();
    await delay(20L);
    println("cancelled");
}
```

```output
cancelled
```

## Timer.stopped

Await it to keep a program running for as long as its timer does. When the action throws, the timer stops and the exception comes out here.

```java
import { Timer } from "lynx:async";

async Task<void> main()
{
    Timer timer = Timer.every(1L, () ->
    {
        throw new Exception("the disk is full");
    });
    try
    {
        await timer.stopped();
    }
    catch (Exception error)
    {
        println(error.message);
    }
}
```

```output
the disk is full
```

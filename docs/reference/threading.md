# lynx:threading

Several threads, for work that keeps the processor busy. For waiting, such as for the network, tasks are simpler: see [asynchronous programming](/asynchronous-programming).

Threads share every object. When two of them use the same variable and one writes to it, protect it with a [Mutex](/std/threading/Mutex), or use an [AtomicLong](/std/threading/AtomicLong).

## ThreadException

It is rare: the system has to be out of threads or memory.

```java no-run
import { Thread, ThreadException } from "lynx:threading";

try
{
    Thread.start(() -> println("working")).join();
}
catch (ThreadException error)
{
    println("too many threads: " + error.message);
}
```

## Thread

```java
import { AtomicLong, Thread } from "lynx:threading";
import { List } from "lynx:collections";

AtomicLong total = new AtomicLong(0L);
List<Thread> threads = new List<Thread>();
for (integer i = 1; i <= 4; i++)
{
    integer part = i;
    threads.add(Thread.start(() ->
    {
        total.add(part);
    }));
}
for (Thread thread : threads)
{
    thread.join();
}
println(total.get());
```

```output
10
```

## Thread.start

The thread runs at once. Keep the result to [join](/std/threading/Thread/join) it: the program can otherwise end before the thread does.

```java
import { Thread } from "lynx:threading";

Thread thread = Thread.start(() -> println("on another thread"));
thread.join();
println("back again");
```

```output
on another thread
back again
```

## Thread.join

An exception that ended the thread comes out here, so it is not lost.

```java
import { Thread } from "lynx:threading";

Thread thread = Thread.start(() ->
{
    throw new Exception("it broke");
});
try
{
    thread.join();
}
catch (Exception error)
{
    println(error.message);
}
```

```output
it broke
```

## Thread.sleep

It stops the whole thread, with every task on it. In `async` code, use [delay](/std/async/delay).

```java
import { Thread } from "lynx:threading";

println("wait");
Thread.sleep(20L);
println("go");
```

```output
wait
go
```

## Mutex

Everything that uses the shared data has to hold the same mutex, also code that only reads. [withLock](/std/threading/Mutex/withLock) is the safest way.

```java
import { Mutex, Thread } from "lynx:threading";

class Account
{
    private integer balance = 0;
    private Mutex mutex = new Mutex();

    public void deposit(integer amount)
    {
        mutex.withLock(() ->
        {
            balance += amount;
        });
    }

    public integer total()
    {
        return balance;
    }
}

void main()
{
    Account account = new Account();
    Action work = () ->
    {
        for (integer i = 0; i < 1000; i++)
        {
            account.deposit(1);
        }
    };
    Thread first = Thread.start(work);
    Thread second = Thread.start(work);
    first.join();
    second.join();
    println(account.total());
}
```

```output
2000
```

## Mutex.lock

Always unlock in a `finally`, or use [withLock](/std/threading/Mutex/withLock). A thread that locks a mutex it holds already waits forever.

```java
import { Mutex } from "lynx:threading";

Mutex mutex = new Mutex();
mutex.lock();
try
{
    println("only one thread at a time");
}
finally
{
    mutex.unlock();
}
```

```output
only one thread at a time
```

## Mutex.unlock

```java
import { Mutex } from "lynx:threading";

Mutex mutex = new Mutex();
mutex.lock();
mutex.unlock();
println(mutex.tryLock());
```

```output
true
```

## Mutex.tryLock

For work that can be skipped when somebody else is doing it already.

```java
import { Mutex, Thread } from "lynx:threading";

Mutex mutex = new Mutex();
mutex.lock();
Thread other = Thread.start(() -> println(mutex.tryLock() ? "mine" : "busy"));
other.join();
mutex.unlock();
```

```output
busy
```

## Mutex.withLock

```java
import { Mutex } from "lynx:threading";

Mutex mutex = new Mutex();
try
{
    mutex.withLock(() ->
    {
        throw new Exception("inside");
    });
}
catch (Exception error)
{
    println(error.message);
}
println(mutex.tryLock());
```

```output
inside
true
```

## AtomicLong

For a counter that several threads change. It is faster than a mutex, but covers only the one number.

```java
import { AtomicLong, Thread } from "lynx:threading";

AtomicLong hits = new AtomicLong(0L);
Action work = () ->
{
    for (integer i = 0; i < 1000; i++)
    {
        hits.increment();
    }
};
Thread first = Thread.start(work);
Thread second = Thread.start(work);
first.join();
second.join();
println(hits);
```

```output
2000
```

## AtomicLong.get

```java
import { AtomicLong } from "lynx:threading";

println(new AtomicLong(5L).get());
```

```output
5
```

## AtomicLong.set

To change a value depending on what it was, use [add](/std/threading/AtomicLong/add) or [compareAndSet](/std/threading/AtomicLong/compareAndSet): between a `get` and a `set`, another thread can come in.

```java
import { AtomicLong } from "lynx:threading";

AtomicLong level = new AtomicLong(1L);
level.set(9L);
println(level.get());
```

```output
9
```

## AtomicLong.add

```java
import { AtomicLong } from "lynx:threading";

AtomicLong balance = new AtomicLong(100L);
println(balance.add(-30L));
println(balance.add(5L));
```

```output
70
75
```

## AtomicLong.increment

It returns the new number, so every caller gets a different one: a simple way to hand out identifiers.

```java
import { AtomicLong } from "lynx:threading";

AtomicLong nextId = new AtomicLong(0L);
println(nextId.increment());
println(nextId.increment());
```

```output
1
2
```

## AtomicLong.compareAndSet

The way to do any other change without a lock: read, calculate, and try again when another thread was faster.

```java
import { AtomicLong } from "lynx:threading";

AtomicLong highest = new AtomicLong(10L);

long score = 25L;
long current = highest.get();
while (score > current && !highest.compareAndSet(current, score))
{
    current = highest.get();
}
println(highest.get());
```

```output
25
```

## AtomicLong.toString

```java
import { AtomicLong } from "lynx:threading";

println("count: " + new AtomicLong(3L));
```

```output
count: 3
```

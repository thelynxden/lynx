# lynx:networking

TCP connections, for protocols of your own. For the web, use [lynx:http](/std/http).

Everything that waits returns a [Task](/std/core/Task), so one thread can serve many connections. The examples talk to themselves over `127.0.0.1`, and port 0 asks the system for a free one.

## NetworkException

```java
import { NetworkException, TcpListener, TcpStream } from "lynx:networking";

async Task<void> main()
{
    TcpListener listener = TcpListener.listen("127.0.0.1", 0);
    integer port = listener.port();
    listener.close();
    try
    {
        await TcpStream.connect("127.0.0.1", port);
    }
    catch (NetworkException error)
    {
        println("nobody is listening");
    }
}
```

```output
nobody is listening
```

## TcpListener

A server: it waits for connections, and gives each one its own task.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> greet(TcpListener listener)
{
    try (TcpStream client = await listener.accept())
    {
        await client.write("welcome");
    }
}

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<void> greeting = greet(listener);
        try (TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port()))
        {
            println(await stream.readAll());
        }
        await greeting;
    }
}
```

```output
welcome
```

## TcpListener.listen

`127.0.0.1` is reachable only from the same computer. `""` listens on every address, so other computers can connect.

```java
import { TcpListener } from "lynx:networking";

try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
{
    println(listener.port() > 0);
}
```

```output
true
```

## TcpListener.port

```java
import { TcpListener } from "lynx:networking";

try (TcpListener first = TcpListener.listen("127.0.0.1", 0);
    TcpListener second = TcpListener.listen("127.0.0.1", 0))
{
    println(first.port() == second.port());
}
```

```output
false
```

## TcpListener.accept

Call it again for the next connection, usually in a loop.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> serve(TcpListener listener, integer clients)
{
    for (integer i = 1; i <= clients; i++)
    {
        try (TcpStream client = await listener.accept())
        {
            await client.write("you are number " + i);
        }
    }
}

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<void> serving = serve(listener, 2);
        for (integer i = 0; i < 2; i++)
        {
            try (TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port()))
            {
                println(await stream.readAll());
            }
        }
        await serving;
    }
}
```

```output
you are number 1
you are number 2
```

## TcpListener.close

Connections that were accepted already stay open.

```java
import { TcpListener } from "lynx:networking";

TcpListener listener = TcpListener.listen("127.0.0.1", 0);
listener.close();
println("closed");
```

```output
closed
```

## TcpStream

TCP sends a stream of bytes, not messages: two writes can arrive in one read, and one write in two. Your protocol has to say where a message ends, for example with a line break.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> echo(TcpListener listener)
{
    try (TcpStream client = await listener.accept())
    {
        string text = await client.read(1024);
        await client.write(text.toUpperCase());
    }
}

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<void> server = echo(listener);
        try (TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port()))
        {
            await stream.write("hello");
            println(await stream.readAll());
        }
        await server;
    }
}
```

```output
HELLO
```

## TcpStream.connect

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port());
        println("connected");
        stream.close();
    }
}
```

```output
connected
```

## TcpStream.read

It returns as soon as something is there, which can be less than `max`. `""` means that the other side has closed the connection.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> send(TcpListener listener)
{
    try (TcpStream client = await listener.accept())
    {
        await client.write("abcdef");
    }
}

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<void> sending = send(listener);
        try (TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port()))
        {
            string part = await stream.read(2);
            while (!part.isEmpty())
            {
                println(part);
                part = await stream.read(2);
            }
        }
        await sending;
    }
}
```

```output
ab
cd
ef
```

## TcpStream.readAll

It waits until the other side closes, so do not use it on a connection that stays open.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> send(TcpListener listener)
{
    try (TcpStream client = await listener.accept())
    {
        await client.write("one ");
        await client.write("two");
    }
}

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<void> sending = send(listener);
        try (TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port()))
        {
            println(await stream.readAll());
        }
        await sending;
    }
}
```

```output
one two
```

## TcpStream.readBytes

Like [read](/std/networking/TcpStream/read), for binary data: what has arrived, up to a limit. An empty array means that the other side has closed the connection.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> serve(TcpListener listener)
{
    try (TcpStream client = await listener.accept())
    {
        ubyte[] data = [1, 2, 3];
        await client.writeBytes(data);
    }
}

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<void> serving = serve(listener);
        try (TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port()))
        {
            integer total = 0;
            while (true)
            {
                ubyte[] part = await stream.readBytes(4096);
                if (part.length() == 0)
                {
                    break;
                }
                total += part.length();
            }
            println(total);
        }
        await serving;
    }
}
```

```output
3
```

## TcpStream.readExactly

For protocols that say how long a message is: waits until that many bytes have arrived. When the length comes from the other side, check it first, because the array is made before the data arrives.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> serve(TcpListener listener)
{
    try (TcpStream client = await listener.accept())
    {
        ubyte[] message = [2, 104, 105];
        await client.writeBytes(message);
    }
}

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<void> serving = serve(listener);
        try (TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port()))
        {
            ubyte[] length = await stream.readExactly(1);
            println(await stream.readExactly(length[0] as integer));
        }
        await serving;
    }
}
```

```output
[104, 105]
```

## TcpStream.writeBytes

Sends a `ubyte[]`. It is copied right away, so the array can be used again without waiting.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> serve(TcpListener listener)
{
    try (TcpStream client = await listener.accept())
    {
        println(await client.readExactly(4));
    }
}

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<void> serving = serve(listener);
        try (TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port()))
        {
            ubyte[] data = [222, 173, 190, 239];
            await stream.writeBytes(data);
        }
        await serving;
    }
}
```

```output
[222, 173, 190, 239]
```

## TcpStream.write

It finishes when the system has taken all the data, which does not mean that the other side has read it.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<TcpStream> accepted = listener.accept();
        TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port());
        await stream.write("ping");
        stream.close();
        try (TcpStream client = await accepted)
        {
            println(await client.readAll());
        }
    }
}
```

```output
ping
```

## TcpStream.close

The other side sees the end of the data. `try (...)` closes a stream for you.

```java
import { TcpListener, TcpStream } from "lynx:networking";

async Task<void> main()
{
    try (TcpListener listener = TcpListener.listen("127.0.0.1", 0))
    {
        Task<TcpStream> accepted = listener.accept();
        TcpStream stream = await TcpStream.connect("127.0.0.1", listener.port());
        stream.close();
        try (TcpStream client = await accepted)
        {
            println((await client.read(10)).isEmpty());
        }
    }
}
```

```output
true
```

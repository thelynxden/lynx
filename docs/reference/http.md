# lynx:http

An HTTP client and a server. Both use tasks, so a program can do many requests at the same time.

Only `http://` works for now. For `https://`, put a server such as Caddy or nginx in front, or call a program such as `curl` with [run](/std/process/run). The examples start a small server on the same computer and ask it.

## HttpRequest

What the client asked for. A server's handler gets one.

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) ->
        new HttpResponse(200, request.method + " " + request.path + ": " + request.body));
    string address = "http://127.0.0.1:" + server.port();
    HttpResponse response = await Http.post(address + "/items?page=2", "new item");
    println(response.body);
    server.close();
}
```

```output
POST /items?page=2: new item
```

## HttpRequest.header

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) ->
        new HttpResponse(200, "connection: " + request.header("CONNECTION")));
    string address = "http://127.0.0.1:" + server.port();
    println((await Http.get(address)).body);
    server.close();
}
```

```output
connection: close
```

## HttpResponse

What a handler returns, and what a client gets. A status of 404 or 500 is an answer like any other and does not throw, so look at `status`.

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) -> new HttpResponse(404, "nothing here"));
    string address = "http://127.0.0.1:" + server.port();
    HttpResponse response = await Http.get(address + "/missing");
    println(response.status == 200 ? response.body : "failed with " + response.status);
    server.close();
}
```

```output
failed with 404
```

## HttpResponse.header

```java
import { HttpResponse } from "lynx:http";

HttpResponse response = new HttpResponse(200, "{}").with("Content-Type", "application/json");
println(response.header("content-type"));
println(response.header("etag").isEmpty());
```

```output
application/json
true
```

## HttpResponse.with

It returns the response, so several can follow each other.

```java
import { HttpResponse } from "lynx:http";

HttpResponse response = new HttpResponse(302, "")
    .with("Location", "/login")
    .with("Cache-Control", "no-store");
println(response.header("Location"));
```

```output
/login
```

## Http

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) -> new HttpResponse(200, "Hello"));
    string address = "http://127.0.0.1:" + server.port();
    HttpResponse response = await Http.get(address);
    println(response.status + " " + response.body);
    server.close();
}
```

```output
200 Hello
```

## Http.get

Several requests at once are as fast as the slowest of them:

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";
import { List } from "lynx:collections";
import { all } from "lynx:async";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) -> new HttpResponse(200, "page " + request.path));
    List<Task<HttpResponse>> pages = new List<Task<HttpResponse>>();
    for (string path : ["/a", "/b"])
    {
        pages.add(Http.get("http://127.0.0.1:" + server.port() + path));
    }
    for (HttpResponse page : await all(pages))
    {
        println(page.body);
    }
    server.close();
}
```

```output
page /a
page /b
```

## Http.post

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) ->
        new HttpResponse(201, "stored " + request.body.length() + " bytes"));
    string address = "http://127.0.0.1:" + server.port();
    HttpResponse response = await Http.post(address, "{\"name\": \"Ada\"}");
    println(response.status + " " + response.body);
    server.close();
}
```

```output
201 stored 15 bytes
```

## Http.send

For methods that have no function of their own.

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) ->
        new HttpResponse(200, request.method + " " + request.path));
    string address = "http://127.0.0.1:" + server.port();
    println((await Http.send("DELETE", address + "/items/4", "")).body);
    server.close();
}
```

```output
DELETE /items/4
```

## HttpServer

The handler runs for each request and returns its response. A handler that throws gives the client a 500, and the server goes on. A real server ends with `await server.stopped()`, which keeps the program running.

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

HttpResponse route(HttpRequest request)
{
    return switch (request.path)
    {
        case "/" -> new HttpResponse(200, "Welcome");
        case "/health" -> new HttpResponse(200, "ok");
        default -> new HttpResponse(404, "no such page");
    };
}

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) -> route(request));
    string address = "http://127.0.0.1:" + server.port();
    println((await Http.get(address + "/health")).body);
    println((await Http.get(address + "/nowhere")).status);
    server.close();
    await server.stopped();
}
```

```output
ok
404
```

## HttpServer.listen

`127.0.0.1` is reachable only from the same computer, and `""` from others too. A port that is in use already throws a [NetworkException](/std/networking/NetworkException).

```java no-run
import { HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("", 8080, (HttpRequest request) -> new HttpResponse(200, "Hello"));
    println("http://localhost:" + server.port());
    await server.stopped();
}
```

## HttpServer.port

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) -> new HttpResponse(200, "Hello"));
    string address = "http://127.0.0.1:" + server.port();
    println(server.port() > 0);
    println((await Http.get(address)).status);
    server.close();
}
```

```output
true
200
```

## HttpServer.close

```java
import { Http, HttpRequest, HttpResponse, HttpServer } from "lynx:http";

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) -> new HttpResponse(200, "Hello"));
    string address = "http://127.0.0.1:" + server.port();
    println((await Http.get(address)).body);
    server.close();
    await server.stopped();
    println("closed");
}
```

```output
Hello
closed
```

## HttpServer.stopped

```java
import { HttpRequest, HttpResponse, HttpServer } from "lynx:http";
import { delay } from "lynx:async";

async Task<void> closeSoon(HttpServer server)
{
    await delay(10L);
    server.close();
}

async Task<void> main()
{
    HttpServer server = HttpServer.listen("127.0.0.1", 0, (HttpRequest request) -> new HttpResponse(200, ""));
    Task<void> closing = closeSoon(server);
    await server.stopped();
    await closing;
    println("stopped");
}
```

```output
stopped
```

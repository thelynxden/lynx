# lynx:process

Running other programs.

## run

It waits until the program ends, and the program prints to the same terminal. No shell is involved, so `*`, `|`, and `>` have no special meaning, and an argument with spaces needs no quotes.

An exit code of 0 means success by convention. A program that is not there throws; one that fails does not.

```java
import { run } from "lynx:process";
import { FileNotFoundException } from "lynx:filesystem";
import { List } from "lynx:collections";

try
{
    run("no-such-program", new List<string>());
}
catch (FileNotFoundException error)
{
    println(error.message);
}
```

```output
cannot run `no-such-program`: it does not exist
```

```java no-run
import { run } from "lynx:process";
import { List } from "lynx:collections";

List<string> arguments = new List<string>();
arguments.add("commit");
arguments.add("-m");
arguments.add("a message with spaces");
integer code = run("git", arguments);
if (code != 0)
{
    println("git failed with " + code);
}
```

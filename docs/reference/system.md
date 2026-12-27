# lynx:system

The environment that a program runs in.

## environment

Null means that the variable is not set. On Windows, names are the same in capitals and small letters. Do not print secrets that come from here.

```java
import { environment } from "lynx:system";

string mode = environment("LYNX_DOCS_NOT_SET") ?? "development";
println(mode);
println(environment("PATH") != null);
```

```output
development
true
```

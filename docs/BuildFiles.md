# Build files: `project.lynxb`

The design of Phase 28 in [TASKS.md](TASKS.md): one build file, in a language of its own, instead of `lynx.yaml` and `lynx.build.lynx`. Settings read like HOCON, tasks like Gradle's Kotlin files, and the code in tasks is ordinary Lynx. Whole examples are in [examples/build-files](examples/build-files/README.md).

```
import * as Files from "lynx:filesystem";

project {
    name = "weather"
    version = "2.1.0"
}

dependencies {
    http-tools = "1.4.0"
}

task clean {
    run {
        Files.deleteRecursively("out");
    }
}
```

## Why

| Today | Problem |
|---|---|
| `lynx.yaml` | Indentation decides the meaning, and nothing can be computed or shared between projects |
| `lynx.build.lynx` | Ten lines of code for a name and a version. Den has to compile and run it to learn anything, so such a project cannot be published, edited by `den add`, or used as a dependency |
| Both | Two ways to do the same, and a project has to switch from one to the other as it grows |

## Settings

A setting is `name = value`, and ends with its line. Blocks group settings, and dots do the same:

```
compiler {
    optimization = release
}
compiler.optimization = release        // the same
```

| Value | Example |
|---|---|
| Text | `"weather"`, `"weather-${project.version}"`, and `"""` for several lines |
| Numbers, `true`, `false` | `8` |
| A choice | `release`, `library` |
| List | `["minecraft", "nbt"]`; a line break separates as well as a comma |
| Another setting | `project.version` |
| The environment | `env("BUILD_NUMBER") ?? "local"` |

- `let image = "..."` names a value of the file's own.
- A later setting replaces an earlier one, and `+=` adds to a list. A block that comes twice is merged. Only a dependency cannot be set twice.
- An unknown setting is an error that names the line and the nearest known one.
- Comments are `//` and `/* */`.

The settings are those of `lynx.yaml` (Specification §24.1), in lowercase: `Build.DebugSymbols` is `build.debugSymbols`. The grammar and the exact rules are in Specification §24.3.

## Dependencies

```
dependencies {
    http-tools = "1.4.0"
    colors = path("../colors")
    charts = git("https://github.com/example/charts", tag = "v0.9.2")
}
```

## Profiles and conditions

```
profile release {
    compiler.optimization = release
}

when os == "windows" {
    output.name = "Weather"
}
```

`den build --profile release` applies a profile's settings last, as `den run`, `test`, and `clean` do. Conditions can use `os`, `arch`, and `env(...)`.

## Tasks

```
task generateBlocks {
    description = "Writes src/generated/blocks.lynx from data/blocks.txt"
    before = build
    inputs = ["data/blocks.txt"]
    outputs = ["src/generated/blocks.lynx"]

    run {
        string[] names = Files.readLines("data/blocks.txt");
        Files.write("src/generated/blocks.lynx", blockModule(names));
    }
}
```

- **Inside `run` is ordinary Lynx**, with its types, semicolons, and errors. Everywhere else are settings. That is the whole border between the two.
- `before = build` runs the task in every build. Without it, a task runs only for `den task <name>`. Today every task runs in every build.
- With `inputs` and `outputs`, a task is skipped while no input has changed and every output exists.
- `after` lists the tasks that have to finish first; `build` is the project's own build.
- `import` works as in Lynx (§19), from `lynx:` modules and files, so longer code can live in modules of its own and be tested.
- `include "../shared.lynxb"` merges another file's settings, as if they stood there.

## What Den reads without running anything

`project`, `dependencies`, `source`, and `output.type` hold fixed values only: text, lists, and other fixed settings. They cannot use `env` or `let`, or be set in a `when`, a profile, or an included file. So Den reads them without compiling or running code, and:

- `den add`, `remove`, and `update` can edit the file, and keep its comments and layout,
- a project with tasks can be published, and used as a dependency,
- **a dependency's build file never runs its tasks or evaluates its code on your computer.** A package has to contain the sources that its tasks generate.

A project whose file has no `run`, `import`, or `env` needs no compilation at all, and starts as fast as with `lynx.yaml`. For the others, Den compiles the tasks once and keeps the program (Architecture §8.2).

## Compared with HOCON and Gradle

| | HOCON | Gradle (Kotlin) | `project.lynxb` |
|---|---|---|---|
| Blocks, dots, merging, `include` | yes | partly | yes |
| Unquoted text | anything, so typing errors become values | no | only known choices such as `release` |
| Unknown settings | ignored | an error | an error with a suggestion |
| Code | no | everywhere | only in `run` |
| Readable without running it | yes | no | the parts other tools need |

## From the old files

- `den migrate` writes `project.lynxb` from `lynx.yaml`, with its comments. For `lynx.build.lynx` it moves the settings, and writes a `task` for each task, whose code has to be moved by hand.
- For one release, Den reads the old files and says how to migrate. After that it only explains.
- Two of the three files in one project is an error.

## To decide

1. How long the old files keep working: one release is proposed.
2. Whether tasks get parameters, such as `den task image --tag beta`. Not in the first version.

# Build files

How `project.lynxb` looks, as designed in [BuildFiles.md](../../BuildFiles.md). `den new` creates such a file, and `den migrate` turns an older project's `lynx.yaml` into one (Phase 28 in [TASKS.md](../../TASKS.md)).

| Example | Shows |
|---|---|
| [minimal](minimal/project.lynxb) | The least a project needs |
| [library](library/project.lynxb) | A package for the registry |
| [application](application/project.lynxb) | Dependencies, a shared file, profiles, and settings for one system |
| [minecraft-server](minecraft-server/project.lynxb) | Tasks with Lynx code, generated sources, and an imported module |

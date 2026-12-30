# lynx:filesystem

Files, directories, and paths. A path is a string with `/` between its parts, on Windows too.

The functions that work on a whole file, [read](/std/filesystem/read) and [write](/std/filesystem/write), are enough most of the time. [File](/std/filesystem/File) is for large files and for writing bit by bit.

The examples work in a [temporary directory](/std/filesystem/tempDirectory) and delete it at the end.

## IOException

All problems with files are `IOException`s. Catch one of the more exact classes for the cases you can do something about.

```java
import { read, IOException } from "lynx:filesystem";

try
{
    read("no/such/file.txt");
}
catch (IOException error)
{
    println(error.message);
}
```

```output
cannot read `no/such/file.txt`: it does not exist
```

## FileNotFoundException

Catching it is better than asking [exists](/std/filesystem/exists) first: the file can disappear between the question and the use.

```java
import { read, FileNotFoundException } from "lynx:filesystem";

string settings = "";
try
{
    settings = read("settings.that.do.not.exist");
}
catch (FileNotFoundException error)
{
    settings = "defaults";
}
println(settings);
```

```output
defaults
```

## PermissionException

The program does not have the rights for what it tried.

```java no-run
import { write, PermissionException } from "lynx:filesystem";

try
{
    write("/etc/hosts", "");
}
catch (PermissionException error)
{
    println("run it as an administrator");
}
```

## FileExistsException

```java
import { createDirectory, deleteRecursively, join, tempDirectory, FileExistsException } from "lynx:filesystem";

string dir = tempDirectory();
createDirectory(join(dir, "logs"));
try
{
    createDirectory(join(dir, "logs"));
}
catch (FileExistsException error)
{
    println("it is there already");
}
deleteRecursively(dir);
```

```output
it is there already
```

## read

The whole file goes into memory at once. For a file of many megabytes, read line by line with [File](/std/filesystem/File).

```java
import { read, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "note.txt");
write(path, "buy milk");
println(read(path));
deleteRecursively(dir);
```

```output
buy milk
```

## readLines

Line breaks of Windows and of Unix both work.

```java
import { readLines, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "names.txt");
write(path, "Ada\nLinus\n");
for (string name : readLines(path))
{
    println("Hello, " + name);
}
deleteRecursively(dir);
```

```output
Hello, Ada
Hello, Linus
```

## write

It replaces what was in the file without asking. [append](/std/filesystem/append) keeps it. The directory has to exist.

```java
import { read, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "score.txt");
write(path, "10");
write(path, "20");
println(read(path));
deleteRecursively(dir);
```

```output
20
```

## readBytes

The whole file as raw bytes, for files that are not text. [ByteBuffer](/std/bytes/ByteBuffer) reads numbers and text from them.

```java
import { readBytes, writeBytes, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string file = join(dir, "level.dat");
ubyte[] data = [10, 0, 255];
writeBytes(file, data);
println(readBytes(file));
deleteRecursively(dir);
```

```output
[10, 0, 255]
```

## writeBytes

Replaces the whole file, like [write](/std/filesystem/write).

```java
import { ByteBuffer } from "lynx:bytes";
import { size, writeBytes, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string file = join(dir, "score.bin");
ByteBuffer buffer = new ByteBuffer();
buffer.writeLong(125000);
writeBytes(file, buffer.toBytes());
println(size(file));
deleteRecursively(dir);
```

```output
8
```

## appendBytes

Adds to the end of the file, like [append](/std/filesystem/append).

```java
import { appendBytes, readBytes, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string file = join(dir, "log.bin");
ubyte[] entry = [1, 2];
appendBytes(file, entry);
appendBytes(file, entry);
println(readBytes(file));
deleteRecursively(dir);
```

```output
[1, 2, 1, 2]
```

## append

Each call opens and closes the file. For many small pieces, keep a [File](/std/filesystem/File) open.

```java
import { append, read, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string log = join(dir, "app.log");
append(log, "started\n");
append(log, "stopped\n");
print(read(log));
deleteRecursively(dir);
```

```output
started
stopped
```

## exists

```java
import { exists, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
println(exists(dir));
println(exists(join(dir, "nothing.txt")));
deleteRecursively(dir);
```

```output
true
false
```

## isDirectory

It is `false` for a path that does not exist.

```java
import { isDirectory, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
write(join(dir, "a.txt"), "");
println(isDirectory(dir));
println(isDirectory(join(dir, "a.txt")));
deleteRecursively(dir);
```

```output
true
false
```

## isFile

It is `false` for a path that does not exist.

```java
import { isFile, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
write(join(dir, "a.txt"), "");
println(isFile(join(dir, "a.txt")));
println(isFile(dir));
deleteRecursively(dir);
```

```output
true
false
```

## size

```java
import { size, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "data.bin");
write(path, "12345");
println(size(path) + " bytes");
deleteRecursively(dir);
```

```output
5 bytes
```

## createDirectory

```java
import { createDirectory, isDirectory, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string photos = join(dir, "photos");
createDirectory(photos);
println(isDirectory(photos));
deleteRecursively(dir);
```

```output
true
```

## createDirectories

Safe to call every time a program starts, because directories that are there already are fine.

```java
import { createDirectories, isDirectory, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string deep = join(dir, "2026/12/28");
createDirectories(deep);
createDirectories(deep);
println(isDirectory(deep));
deleteRecursively(dir);
```

```output
true
```

## delete

There is no recycle bin: what it deletes is gone.

```java
import { delete, exists, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "old.txt");
write(path, "");
delete(path);
println(exists(path));
deleteRecursively(dir);
```

```output
false
```

## deleteRecursively

Be careful with a path that comes from somewhere else: everything below it goes, and nothing asks first.

```java
import { deleteRecursively, exists, write, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
write(join(dir, "a.txt"), "");
write(join(dir, "b.txt"), "");
deleteRecursively(dir);
println(exists(dir));
```

```output
false
```

## list

The result has names, not paths; [join](/std/filesystem/join) makes paths of them.

```java
import { list, size, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
write(join(dir, "b.txt"), "22");
write(join(dir, "a.txt"), "1");
for (string name : list(dir))
{
    println(name + ": " + size(join(dir, name)));
}
deleteRecursively(dir);
```

```output
a.txt: 1
b.txt: 2
```

## tempDirectory

Every call makes another one, so two runs of a program do not get in each other's way.

```java
import { tempDirectory, isDirectory, deleteRecursively } from "lynx:filesystem";

string first = tempDirectory();
string second = tempDirectory();
println(first == second);
println(isDirectory(first));
deleteRecursively(first);
deleteRecursively(second);
```

```output
false
true
```

## join

It only puts text together, and does not look at the disk.

```java
import { join } from "lynx:filesystem";

println(join("logs", "today.txt"));
println(join("logs/", "today.txt"));
println(join("", "today.txt"));
```

```output
logs/today.txt
logs/today.txt
today.txt
```

## fileName

```java
import { fileName } from "lynx:filesystem";

println(fileName("src/models/user.lynx"));
println(fileName("user.lynx"));
```

```output
user.lynx
user.lynx
```

## parent

```java
import { parent } from "lynx:filesystem";

println(parent("src/models/user.lynx"));
println(parent("user.lynx").isEmpty());
```

```output
src/models
true
```

## extension

```java
import { extension } from "lynx:filesystem";

println(extension("photo.jpg"));
println(extension("archive.tar.gz"));
println(extension(".gitignore").isEmpty());
```

```output
jpg
gz
true
```

## File

Open it in `try (...)`, which closes it in every case. What was written is only sure to be on the disk after that.

```java
import { File, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "log.txt");
try (File file = File.create(path))
{
    file.writeLine("one");
    file.writeLine("two");
}
try (File file = File.openRead(path))
{
    string? line = file.readLine();
    while (line != null)
    {
        println(line.toUpperCase());
        line = file.readLine();
    }
}
deleteRecursively(dir);
```

```output
ONE
TWO
```

## File.open

For log files: what is there stays.

```java
import { File, read, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "log.txt");
write(path, "before\n");
try (File file = File.open(path))
{
    file.writeLine("after");
}
print(read(path));
deleteRecursively(dir);
```

```output
before
after
```

## File.openRead

```java
import { File, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "data.txt");
write(path, "first\nsecond");
try (File file = File.openRead(path))
{
    println(file.readLine());
}
deleteRecursively(dir);
```

```output
first
```

## File.create

It empties a file that exists already.

```java
import { File, read, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "report.txt");
write(path, "old");
try (File file = File.create(path))
{
    file.write("new");
}
println(read(path));
deleteRecursively(dir);
```

```output
new
```

## File.readLine

Null means the end of the file. An empty line is `""`, which is something else.

```java
import { File, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "poem.txt");
write(path, "Roses\n\nViolets\n");
try (File file = File.openRead(path))
{
    integer lines = 0;
    while (file.readLine() != null)
    {
        lines++;
    }
    println(lines);
}
deleteRecursively(dir);
```

```output
3
```

## File.readAll

It goes on where the last read stopped, so a header can be read first.

```java
import { File, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "mail.txt");
write(path, "Subject: hi\nHow are you?");
try (File file = File.openRead(path))
{
    println(file.readLine());
    println(file.readAll());
}
deleteRecursively(dir);
```

```output
Subject: hi
How are you?
```

## File.write

It does not add a line break.

```java
import { File, read, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "row.csv");
try (File file = File.create(path))
{
    file.write("a");
    file.write(",");
    file.write("b");
}
println(read(path));
deleteRecursively(dir);
```

```output
a,b
```

## File.writeLine

```java
import { File, readLines, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "list.txt");
try (File file = File.create(path))
{
    file.writeLine("bread");
    file.writeLine("milk");
}
println(readLines(path).length());
deleteRecursively(dir);
```

```output
2
```

## File.close

`try (...)` calls it. Closing a file twice does nothing the second time.

```java
import { File, read, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "a.txt");
File file = File.create(path);
file.write("done");
file.close();
println(read(path));
deleteRecursively(dir);
```

```output
done
```

## open

```java
import { open, read, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "visits.txt");
for (integer i = 1; i <= 2; i++)
{
    try (var file = open(path))
    {
        file.writeLine("visit " + i);
    }
}
print(read(path));
deleteRecursively(dir);
```

```output
visit 1
visit 2
```

## openRead

```java
import { openRead, write, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "a.txt");
write(path, "hello");
try (var file = openRead(path))
{
    println(file.readAll());
}
deleteRecursively(dir);
```

```output
hello
```

## create

```java
import { create, size, deleteRecursively, join, tempDirectory } from "lynx:filesystem";

string dir = tempDirectory();
string path = join(dir, "zeros.txt");
try (var file = create(path))
{
    for (integer i = 0; i < 100; i++)
    {
        file.write("0");
    }
}
println(size(path));
deleteRecursively(dir);
```

```output
100
```

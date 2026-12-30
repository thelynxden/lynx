# lynx:bytes

Binary data, for network protocols and file formats. Raw data is a `ubyte[]`, and a [ByteBuffer](/std/bytes/ByteBuffer) writes and reads numbers and text in it.

Numbers have their most significant byte first, as in most network protocols. [lynx:networking](/std/networking) and [lynx:filesystem](/std/filesystem) send, receive, read, and write `ubyte[]`.

## DataException

Thrown when data ends too early or is not what it should be. Data from a network can be anything, so catch it where you read a message.

```java
import { ByteBuffer, DataException } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeShort(7);
try
{
    buffer.readInteger();
}
catch (DataException error)
{
    println(error.message);
}
println(buffer.readShort());
```

```output
4 bytes are needed, and 2 are left
7
```

## toBytes

The bytes of a text in UTF-8, where a character takes one to four bytes.

```java
import { toBytes } from "lynx:bytes";

println(toBytes("abc"));
println(toBytes("é").length());
```

```output
[97, 98, 99]
2
```

## toText

The other way round. Bytes that are not valid UTF-8 throw a [DataException](/std/bytes/DataException).

```java
import { toText } from "lynx:bytes";

ubyte[] bytes = [76, 121, 110, 120];
println(toText(bytes));
```

```output
Lynx
```

## ByteBuffer

Bytes that are written at the end and read from the start. It grows as needed, and uses the room of what has been read again, so one buffer can serve a connection for as long as it lives.

A read that needs more bytes than are left reads nothing, so it can be tried again when more data has arrived.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeVarInteger(5);
buffer.writeText("hello");
integer length = buffer.readVarInteger();
println(buffer.readText(length));
```

```output
hello
```

## ByteBuffer.size

How many bytes are left to read, not how many were written.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeInteger(1);
buffer.writeInteger(2);
buffer.readInteger();
println(buffer.size());
```

```output
4
```

## ByteBuffer.isEmpty

Whether everything has been read.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeByte(1);
println(buffer.isEmpty());
buffer.readByte();
println(buffer.isEmpty());
```

```output
false
true
```

## ByteBuffer.clear

Forgets every byte, read or not.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeLong(1);
buffer.clear();
println(buffer.size());
```

```output
0
```

## ByteBuffer.toBytes

A copy of what is left to read, for example to send it. The bytes stay in the buffer.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeShort(258);
println(buffer.toBytes());
println(buffer.size());
```

```output
[1, 2]
2
```

## ByteBuffer.writeByte

Takes an `integer` and writes its lowest 8 bits, so both -1 and 255 write the byte 255.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeByte(255);
buffer.writeByte(-1);
println(buffer.toBytes());
```

```output
[255, 255]
```

## ByteBuffer.writeBoolean

One byte: 1 or 0.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeBoolean(true);
buffer.writeBoolean(false);
println(buffer.toBytes());
```

```output
[1, 0]
```

## ByteBuffer.writeShort

Two bytes: the lowest 16 bits of an `integer`.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeShort(25565);
println(buffer.toBytes());
```

```output
[99, 221]
```

## ByteBuffer.writeInteger

Four bytes.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeInteger(1);
println(buffer.toBytes());
```

```output
[0, 0, 0, 1]
```

## ByteBuffer.writeLong

Eight bytes.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeLong(256);
println(buffer.toBytes());
```

```output
[0, 0, 0, 0, 0, 0, 1, 0]
```

## ByteBuffer.writeFloat

Four bytes, as IEEE 754 defines them.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeFloat(1.0f);
println(buffer.toBytes());
```

```output
[63, 128, 0, 0]
```

## ByteBuffer.writeDouble

Eight bytes, as IEEE 754 defines them.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeDouble(1.0);
println(buffer.toBytes());
```

```output
[63, 240, 0, 0, 0, 0, 0, 0]
```

## ByteBuffer.writeVarInteger

One to five bytes, fewer for small numbers: each byte has seven bits of the number, and its highest bit says whether another follows. This is the format of Minecraft's VarInt.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeVarInteger(1);
println(buffer.size());
buffer.writeVarInteger(25565);
println(buffer.toBytes());
```

```output
1
[1, 221, 199, 1]
```

## ByteBuffer.writeVarLong

The same for a `long`, in one to ten bytes.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeVarLong(300);
println(buffer.toBytes());
println(buffer.readVarLong());
```

```output
[172, 2]
300
```

## ByteBuffer.writeBytes

Copies a whole array into the buffer.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
ubyte[] data = [1, 2, 3];
buffer.writeBytes(data);
println(buffer.size());
```

```output
3
```

## ByteBuffer.writeText

A text in UTF-8, without its length. Protocols that need the length write it first: that of [toBytes](/std/bytes/toBytes), because a character can take several bytes.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeText("hé");
println(buffer.toBytes());
```

```output
[104, 195, 169]
```

## ByteBuffer.readByte

One byte as a signed number. For 0 to 255, use [readUbyte](/std/bytes/ByteBuffer/readUbyte).

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeByte(255);
println(buffer.readByte());
```

```output
-1
```

## ByteBuffer.readUbyte

One byte as a number from 0 to 255.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeByte(255);
println(buffer.readUbyte());
```

```output
255
```

## ByteBuffer.readBoolean

One byte: 0 is `false`, and anything else is `true`.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeByte(0);
buffer.writeByte(1);
println(buffer.readBoolean());
println(buffer.readBoolean());
```

```output
false
true
```

## ByteBuffer.readShort

Two bytes as a signed number.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeShort(-5);
println(buffer.readShort());
```

```output
-5
```

## ByteBuffer.readUshort

Two bytes as a number from 0 to 65535, such as a port.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeShort(50000);
println(buffer.readUshort());
```

```output
50000
```

## ByteBuffer.readInteger

Four bytes.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeInteger(-123456);
println(buffer.readInteger());
```

```output
-123456
```

## ByteBuffer.readLong

Eight bytes.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeLong(1234567890123);
println(buffer.readLong());
```

```output
1234567890123
```

## ByteBuffer.readFloat

Four bytes, as [writeFloat](/std/bytes/ByteBuffer/writeFloat) writes them.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeFloat(0.5f);
println(buffer.readFloat());
```

```output
0.5
```

## ByteBuffer.readDouble

Eight bytes, as [writeDouble](/std/bytes/ByteBuffer/writeDouble) writes them.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeDouble(3.25);
println(buffer.readDouble());
```

```output
3.25
```

## ByteBuffer.readVarInteger

Reads what [writeVarInteger](/std/bytes/ByteBuffer/writeVarInteger) writes. A number that goes on after five bytes throws a [DataException](/std/bytes/DataException).

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeVarInteger(-1);
println(buffer.size());
println(buffer.readVarInteger());
```

```output
5
-1
```

## ByteBuffer.readVarLong

Reads what [writeVarLong](/std/bytes/ByteBuffer/writeVarLong) writes.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeVarLong(9000000000);
println(buffer.readVarLong());
```

```output
9000000000
```

## ByteBuffer.readBytes

The next bytes as an array of their own. The count is checked first, so a wrong length in the data cannot make the program ask for a huge array.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeInteger(16909060);
println(buffer.readBytes(2));
println(buffer.size());
```

```output
[1, 2]
2
```

## ByteBuffer.readText

A text whose length in bytes is known. Bytes that are not valid UTF-8 throw a [DataException](/std/bytes/DataException), and stay in the buffer.

```java
import { ByteBuffer } from "lynx:bytes";

ByteBuffer buffer = new ByteBuffer();
buffer.writeText("hello world");
println(buffer.readText(5));
```

```output
hello
```

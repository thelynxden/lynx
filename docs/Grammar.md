# Lynx — Grammar

**Status:** Draft 0.2, matching [Specification.md](Specification.md).

This is the syntactic grammar a hand-written recursive-descent parser implements. Expressions follow the precedence table in Specification §8.1. Section 4 lists the places where the parser needs more than one token of lookahead, and the rule it uses.

## 1. Notation

```text
Rule = ... ;      definition
A B               sequence
A | B             alternative
[ A ]             optional
{ A }             zero or more
( A )             grouping
"x"               literal token
```

## 2. Lexical grammar

```text
Identifier     = ( Letter | "_" ) { Letter | Digit | "_" } ;      (* not a keyword *)
Letter         = "a".."z" | "A".."Z" ;
Digit          = "0".."9" ;

IntegerLiteral = ( DecimalDigits | "0x" HexDigits | "0b" BinaryDigits ) [ IntegerSuffix ] ;
IntegerSuffix  = "L" | "u" | "uL" ;
DecimalDigits  = Digit { Digit | "_" } ;
HexDigits      = HexDigit { HexDigit | "_" } ;
BinaryDigits   = ( "0" | "1" ) { "0" | "1" | "_" } ;

FloatLiteral   = DecimalDigits "." DecimalDigits [ Exponent ] [ "f" ]
               | DecimalDigits Exponent [ "f" ] ;
Exponent       = ( "e" | "E" ) [ "+" | "-" ] DecimalDigits ;

CharLiteral    = "'" ( CharNoQuote | Escape ) "'" ;
StringLiteral  = '"' { CharNoDoubleQuote | Escape } '"' ;
Escape         = "\" ( "n" | "r" | "t" | "0" | "\" | "'" | '"' )
               | "\u{" HexDigit { HexDigit } "}" ;               (* 1 to 6 digits *)

LineComment    = "//" { any character except newline } ;
BlockComment   = "/*" { any character } "*/" ;                   (* does not nest *)
```

The lexer always emits `>` as a single token and records whether it is immediately followed by another `>` or `=`. The parser joins adjacent tokens into `>>`, `>=`, and `>>=` only in expression position, so `List<List<integer>>` closes two type argument lists.

## 3. Syntactic grammar

### 3.1 Modules

```text
CompilationUnit = { ImportDecl } { TopLevelDecl } EOF ;

ImportDecl      = "import" ImportClause ";" ;
ImportClause    = StringLiteral                                          (* side effect *)
                | Identifier "from" StringLiteral                        (* default *)
                | "{" ImportSpec { "," ImportSpec } [ "," ] "}" "from" StringLiteral
                | "*" "as" Identifier "from" StringLiteral ;             (* namespace *)
ImportSpec      = Identifier [ "as" Identifier ] ;

TopLevelDecl    = [ "export" [ "default" ] ] Declaration
                | "export" "{" ImportSpec { "," ImportSpec } [ "," ] "}" "from" StringLiteral ";" ;

Declaration     = FunctionDecl
                | ClassDecl
                | InterfaceDecl
                | StructDecl
                | EnumDecl
                | AnnotationDecl
                | VariableDecl ";" ;
```

### 3.2 Declarations

```text
Modifiers       = { Annotation | "public" | "protected" | "private" | "static"
                  | "final" | "abstract" | "default" | "async" | "native" } ;
Annotation      = "@" QualifiedName [ "(" [ AnnotationArgs ] ")" ] ;
AnnotationArgs  = Expression                                      (* sets the element "value" *)
                | ElementValue { "," ElementValue } ;
ElementValue    = Identifier "=" Expression ;

FunctionDecl    = Modifiers Type Identifier [ TypeParams ] "(" [ Params ] ")" ( Block | ";" ) ;
Params          = Param { "," Param } ;
Param           = { Annotation } [ "final" ] Type Identifier ;

TypeParams      = "<" TypeParam { "," TypeParam } ">" ;
TypeParam       = Identifier [ "extends" Type { "&" Type } ] ;

ClassDecl       = Modifiers "class" Identifier [ TypeParams ]
                  [ "extends" Type ] [ "implements" TypeList ] ClassBody ;
InterfaceDecl   = Modifiers "interface" Identifier [ TypeParams ]
                  [ "extends" TypeList ] ClassBody ;
StructDecl      = Modifiers "struct" Identifier [ TypeParams ]
                  [ "implements" TypeList ] ClassBody ;
EnumDecl        = Modifiers "enum" Identifier "{" Identifier { "," Identifier } [ "," ] "}" ;
AnnotationDecl  = Modifiers "annotation" Identifier "{" { AnnotationElement } "}" ;
AnnotationElement = Type Identifier "(" ")" [ "default" Expression ] ";" ;

ClassBody       = "{" { Member } "}" ;
Member          = ConstructorDecl
                | FunctionDecl
                | Modifiers Type Identifier [ "=" Expression ] ";" ;    (* field *)
ConstructorDecl = Modifiers Identifier "(" [ Params ] ")" Block ;       (* name = class name *)

VariableDecl    = Modifiers ( Type | "var" ) Identifier [ "=" Expression ] ;
```

`default` in `Modifiers` marks an interface default method. `export default` is handled by `TopLevelDecl` before modifiers are read.

### 3.3 Types

```text
Type            = BaseType [ "?" ] { "[" "]" [ "?" ] } ;
BaseType        = PrimitiveType
                | QualifiedName [ TypeArgs ] ;
PrimitiveType   = "void" | "boolean" | "byte" | "short" | "integer" | "long"
                | "ubyte" | "ushort" | "uinteger" | "ulong" | "isize" | "usize"
                | "float" | "double" | "character" | "string" ;
QualifiedName   = Identifier { "." Identifier } ;          (* Files.File via a namespace import *)
TypeArgs        = "<" [ Type { "," Type } ] ">" ;          (* empty only in new Box<>(...) *)
TypeList        = Type { "," Type } ;
```

`Player?[]` is an array of nullable players. `Player[]?` is a nullable array.

### 3.4 Statements

```text
Block           = "{" { Statement } "}" ;

Statement       = Block
                | LocalVarDecl ";"
                | IfStatement
                | WhileStatement
                | DoStatement
                | ForStatement
                | ForEachStatement
                | SwitchExpression
                | TryStatement
                | "return" [ Expression ] ";"
                | "throw" Expression ";"
                | "break" ";"
                | "continue" ";"
                | Expression ";"
                | ";" ;

LocalVarDecl    = { Annotation } [ "final" ] ( Type | "var" ) Identifier [ "=" Expression ] ;

IfStatement     = "if" "(" Expression ")" Statement [ "else" Statement ] ;
WhileStatement  = "while" "(" Expression ")" Statement ;
DoStatement     = "do" Statement "while" "(" Expression ")" ";" ;
ForStatement    = "for" "(" [ ForInit ] ";" [ Expression ] ";" [ ExpressionList ] ")" Statement ;
ForInit         = LocalVarDecl | ExpressionList ;
ForEachStatement = "for" "(" [ "final" ] ( Type | "var" ) Identifier ":" Expression ")" Statement ;

TryStatement    = "try" [ "(" LocalVarDecl { ";" LocalVarDecl } ")" ] Block
                  { CatchClause } [ "finally" Block ] ;
CatchClause     = "catch" "(" Type { "|" Type } Identifier ")" Block ;

ExpressionList  = Expression { "," Expression } ;
```

A `try` without resources must have at least one `catch` or a `finally`.

### 3.5 Expressions

```text
Expression      = Lambda | Assignment ;

Lambda          = LambdaParams "->" ( Expression | Block ) ;
LambdaParams    = Identifier
                | "(" [ LambdaParam { "," LambdaParam } ] ")" ;
LambdaParam     = [ Type ] Identifier ;

Assignment      = Conditional [ AssignOp Assignment ] ;
AssignOp        = "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^="
                | "<<=" | ">>=" | "??=" ;

Conditional     = Coalesce [ "?" Expression ":" Conditional ] ;
Coalesce        = LogicalOr [ "??" Coalesce ] ;
LogicalOr       = LogicalAnd { "||" LogicalAnd } ;
LogicalAnd      = BitOr { "&&" BitOr } ;
BitOr           = BitXor { "|" BitXor } ;
BitXor          = BitAnd { "^" BitAnd } ;
BitAnd          = Equality { "&" Equality } ;
Equality        = Relational { ( "==" | "!=" ) Relational } ;
Relational      = Shift { ( "<" | "<=" | ">" | ">=" ) Shift
                        | "is" CastType [ Identifier ] } ;
Shift           = Additive { ( "<<" | ">>" ) Additive } ;
Additive        = Multiplicative { ( "+" | "-" ) Multiplicative } ;
Multiplicative  = Cast { ( "*" | "/" | "%" ) Cast } ;
Cast            = Unary { "as" CastType } ;
CastType        = BaseType { "[" "]" } ;                     (* no `?`: see §4.5 *)
Unary           = ( "-" | "+" | "!" | "~" | "++" | "--" | "await" ) Unary
                | Postfix ;

Postfix         = Primary { PostfixOp } ;
PostfixOp       = "." Identifier [ TypeArgs ]
                | "?." Identifier [ TypeArgs ]
                | "(" [ ExpressionList ] ")"
                | "[" Expression "]"
                | "!!" | "++" | "--" ;

Primary         = Literal
                | Identifier [ TypeArgs ]           (* generic call: see §4.3 *)
                | "this"
                | "super"
                | "(" Expression ")"
                | NewExpression
                | ArrayLiteral
                | StructLiteral
                | SwitchExpression ;

Literal         = IntegerLiteral | FloatLiteral | CharLiteral | StringLiteral
                | "true" | "false" | "null" ;

NewExpression   = "new" BaseType "(" [ ExpressionList ] ")" [ ClassBody ]   (* object, anonymous class *)
                | "new" BaseType [ "?" ] "[" Expression "]" { "[" "]" } ;  (* array *)

ArrayLiteral    = "[" [ Expression { "," Expression } [ "," ] ] "]" ;

StructLiteral   = QualifiedName [ TypeArgs ] "{" [ FieldInit { "," FieldInit } [ "," ] ] "}" ;
FieldInit       = Identifier ":" Expression ;

SwitchExpression = "switch" "(" Expression ")" "{" { SwitchArm } "}" ;
SwitchArm       = ( "case" Pattern { "," Pattern } | "default" ) "->" ArmBody ;
ArmBody         = Block | "throw" Expression ";" | Expression ";" ;
Pattern         = [ "-" ] Literal                  (* includes null; `-` only before numbers *)
                | Identifier                       (* enum constant *)
                | Type Identifier ;                (* type pattern with binding *)
```

## 4. Disambiguation rules

The grammar above is ambiguous in a few places. A parser resolves each one as follows.

### 4.1 Declaration or expression statement

A statement that starts with an identifier or primitive type could be a declaration (`Box<integer> x = ...;`) or an expression (`a < b;`). The parser speculatively parses a `Type`. If it succeeds and the next token is an identifier, the statement is a declaration. Otherwise the parser rewinds and parses an expression. Like C#, `a < b > c;` is therefore a declaration of `c`.

### 4.2 Lambda or parenthesized expression

At `(`, the parser scans to the matching `)` and checks whether the next token is `->`. If so, it parses a lambda. A single identifier followed by `->` is also a lambda.

### 4.3 Generic call or comparison

After an identifier, `<` starts a type argument list only if a `TypeArgs` parses successfully and the token after `>` is `(`. Otherwise `<` is the less-than operator. `max<integer>(a, b)` is a generic call; `a < b > (c)` is the same tokens, so a comparison has to be written without that shape (for example `(a < b) > c`, which is a type error anyway).

### 4.4 Struct literal or block

A `QualifiedName` followed by `{` in expression position is a struct literal. This is unambiguous in Lynx because every place where a block follows an expression (`if`, `while`, `for`, `switch`, `catch`) closes the expression with `)` first. Name resolution later checks that the name is a struct.

### 4.5 Nullable type or conditional

In type position, `?` after a type marks it nullable. A statement such as `Foo? x = y;` is handled by §4.1: `Foo?` parses as a type followed by the identifier `x`, so it is a declaration. A conditional expression is never a valid statement on its own, so no valid program is affected.

The type after `is` and `as` cannot end in `?` (`CastType`), so `x is Foo ? a : b` is a conditional expression. Testing against or converting to a nullable type is not useful: `is` already fails for `null`.

### 4.6 Annotation arguments

Inside an annotation's parentheses, an identifier followed by `=` starts a named element (`message = "..."`), not an assignment expression. Anything else is the single `value` element. Assignment expressions are never valid annotation values, so nothing is lost.

### 4.7 Switch as statement or expression

A `switch` at the start of a statement is a switch statement, and its arm expressions are evaluated for their side effects. In any other position it is a switch expression and must be exhaustive.

### 4.8 Prefix `!!`

The lexer always reads `!!` as one token. In postfix position it is the non-null assertion (`value!!`); in prefix position the parser reads it as two `!` operators, so `!!flag` is `!(!flag)`.

## 5. Implementation limits

- Expressions, statements, and types may nest at most 100 levels deep (error E0013). An `else if` chain does not count as nesting, however long it is.
- Nested type declarations and local functions are recognized and reported as not supported yet (error E0014); see Specification §26.

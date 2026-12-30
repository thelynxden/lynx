package config

import (
	"fmt"
	"strings"
	"unicode/utf8"
)

// The parser for build files (project.lynxb; the grammar is in Specification §24.3). It
// reads characters directly, without a lexer: `run` blocks and imports are Lynx code, and
// text can contain values.

type position struct{ line, column int }

// A value as it is written.
type (
	textValue struct {
		at position
		// parts are string pieces and, from ${...}, values.
		parts []any
	}
	numberValue struct {
		at   position
		text string
	}
	boolValue struct {
		at position
		is bool
	}
	// nameValue is a choice, such as `release`, a `let` name, or a setting.
	nameValue struct {
		at   position
		name string
	}
	listValue struct {
		at    position
		items []value
	}
	// envValue is `env("NAME")`, with what follows `??`, if anything.
	envValue struct {
		at       position
		name     string
		fallback value
	}
	// sourceValue is `path("...")` or `git("...", tag = "...")`.
	sourceValue struct {
		at       position
		kind     string
		argument value
		tag      value
		commit   value
	}
)

type value interface{ pos() position }

func (v textValue) pos() position   { return v.at }
func (v numberValue) pos() position { return v.at }
func (v boolValue) pos() position   { return v.at }
func (v nameValue) pos() position   { return v.at }
func (v listValue) pos() position   { return v.at }
func (v envValue) pos() position    { return v.at }
func (v sourceValue) pos() position { return v.at }

// A statement of a build file.
type (
	settingStatement struct {
		at position
		// path has the names of the blocks around the setting too.
		path  string
		add   bool
		value value
		// from, valueFrom, and to are where the statement, its value, and what follows start
		// in the file, for edits.
		from, valueFrom, to int
	}
	letStatement struct {
		at    position
		name  string
		value value
	}
	includeStatement struct {
		at   position
		path string
	}
	profileStatement struct {
		at   position
		name string
		body []any
	}
	whenStatement struct {
		at        position
		condition condition
		body      []any
	}
	taskStatement struct {
		at       position
		name     string
		settings []settingStatement
		run      *Code
	}
	importStatement struct{ code Code }
)

// condition is `left == right`, or two conditions with `&&` or `||`.
type condition struct {
	at          position
	operator    string
	left, right value
	first, rest *condition
}

// Code is Lynx code in a build file, and where it starts.
type Code struct {
	Text         string
	Line, Column int
}

// maxDepth limits how deep values and blocks nest, so that no file exhausts the stack.
const maxDepth = 64

type lynxbParser struct {
	file  string
	data  string
	at    int
	depth int
	// line and column follow `at`; columns count characters.
	line, column int
	// blocks are the blocks outside of any `when`, profile, or task, for edits.
	blocks []blockRange
}

// blockRange is where a block's content starts and where its `}` is.
type blockRange struct {
	path     string
	from, to int
}

// parseLynxb reads a build file's statements. Errors are *Error, raised with panic in the
// parser and recovered here.
func parseLynxb(file string, data []byte) (statements []any, err error) {
	_, statements, err = readLynxb(file, data)
	return statements, err
}

// readLynxb is parseLynxb with the parser, which knows where the blocks are.
func readLynxb(file string, data []byte) (p *lynxbParser, statements []any, err error) {
	defer recoverError(&err)
	p = &lynxbParser{file: file, data: strings.TrimPrefix(string(data), "\ufeff"), line: 1, column: 1}
	if !utf8.ValidString(p.data) {
		return nil, nil, &Error{File: file, Message: "the file is not UTF-8 text"}
	}
	return p, p.statements("", "", false), nil
}

func recoverError(err *error) {
	if r := recover(); r != nil {
		e, ok := r.(*Error)
		if !ok {
			panic(r)
		}
		*err = e
	}
}

func fail(file string, at position, format string, args ...any) {
	panic(&Error{File: file, Line: at.line, Column: at.column, Message: fmt.Sprintf(format, args...)})
}

func (p *lynxbParser) fail(at position, format string, args ...any) {
	fail(p.file, at, format, args...)
}

func (p *lynxbParser) pos() position {
	return position{p.line, p.column}
}

func (p *lynxbParser) peek() byte {
	if p.at < len(p.data) {
		return p.data[p.at]
	}
	return 0
}

func (p *lynxbParser) has(text string) bool { return strings.HasPrefix(p.data[p.at:], text) }

func (p *lynxbParser) advance(n int) {
	for ; n > 0; n-- {
		if p.data[p.at] == '\n' {
			p.line++
			p.column = 1
		} else if utf8.RuneStart(p.data[p.at]) {
			p.column++
		}
		p.at++
	}
}

func (p *lynxbParser) accept(text string) bool {
	if p.has(text) {
		p.advance(len(text))
		return true
	}
	return false
}

func (p *lynxbParser) expect(text, where string) {
	p.space(false)
	if !p.accept(text) {
		p.fail(p.pos(), "expected `%s` %s, found %s", text, where, p.found())
	}
}

// found describes what is at the current position, for errors.
func (p *lynxbParser) found() string {
	switch c := p.peek(); {
	case p.at >= len(p.data):
		return "the end of the file"
	case c == '\n' || c == '\r':
		return "the end of the line"
	case isNameStart(c):
		start := p.at
		end := start
		for end < len(p.data) && isNamePart(p.data[end]) {
			end++
		}
		return "`" + p.data[start:end] + "`"
	default:
		r, _ := utf8.DecodeRuneInString(p.data[p.at:])
		return fmt.Sprintf("`%c`", r)
	}
}

// space skips spaces and comments, and line breaks when `lines` is set.
func (p *lynxbParser) space(lines bool) {
	for p.at < len(p.data) {
		switch c := p.peek(); {
		case c == ' ' || c == '\t' || c == '\r':
			p.advance(1)
		case c == '\n' && lines:
			p.advance(1)
		case p.has("//"):
			for p.at < len(p.data) && p.peek() != '\n' {
				p.advance(1)
			}
		case p.has("/*"):
			p.blockComment()
		default:
			return
		}
	}
}

func (p *lynxbParser) blockComment() {
	at := p.pos()
	end := strings.Index(p.data[p.at+2:], "*/")
	if end < 0 {
		p.fail(at, "this comment has no `*/`")
	}
	p.advance(2 + end + 2)
}

func isNameStart(c byte) bool {
	return c == '_' || 'a' <= c && c <= 'z' || 'A' <= c && c <= 'Z'
}

// Names can have `-`, as packages do.
func isNamePart(c byte) bool { return isNameStart(c) || '0' <= c && c <= '9' || c == '-' }

func (p *lynxbParser) name(what string) string {
	if !isNameStart(p.peek()) {
		p.fail(p.pos(), "expected %s, found %s", what, p.found())
	}
	start := p.at
	for isNamePart(p.peek()) {
		p.advance(1)
	}
	return p.data[start:p.at]
}

// path is one or more names with dots between them.
func (p *lynxbParser) path(what string) string {
	path := p.name(what)
	for p.accept(".") {
		path += "." + p.name("a name after `.`")
	}
	return path
}

func (p *lynxbParser) enter(at position) {
	if p.depth++; p.depth > maxDepth {
		p.fail(at, "this is nested too deeply")
	}
}

// statements reads up to the end of the file or, in a block, its `}`. `prefix` is the path
// of the blocks around, with a dot at its end; `inside` names a `when` or profile around,
// which holds settings only; `block` says whether a `}` ends the statements.
func (p *lynxbParser) statements(prefix, inside string, block bool) []any {
	open := p.pos()
	p.enter(open)
	defer func() { p.depth-- }()
	var all []any
	for {
		p.space(true)
		if p.at >= len(p.data) {
			if block {
				p.fail(open, "this block has no `}`")
			}
			return all
		}
		if block && p.accept("}") {
			return all
		}
		at, start := p.pos(), p.at
		path := p.path("a setting")
		p.space(false)
		// `let`, `profile` and the like are words only where a name or text follows, so
		// they could also be settings.
		follows := isNameStart(p.peek())
		quoted := p.peek() == '"'
		topLevel := func(what string) {
			if prefix != "" || inside != "" {
				p.fail(at, "%s cannot be inside a block", what)
			}
		}
		switch {
		case path == "let" && follows:
			topLevel("`let`")
			name := p.name("a name")
			p.expect("=", "after the name")
			all = append(all, letStatement{at, name, p.value(true)})
		case path == "include" && quoted:
			topLevel("`include`")
			all = append(all, includeStatement{at, p.plainText("a file to include")})
		case path == "import" && (follows || p.peek() == '{' || p.peek() == '*'):
			topLevel("`import`")
			all = append(all, importStatement{p.importCode(at, start)})
			continue
		case path == "profile" && follows:
			topLevel("a profile")
			name := p.name("a name")
			p.expect("{", "after the profile's name")
			all = append(all, profileStatement{at, name, p.statements("", "a profile", true)})
		case path == "when" && (follows || quoted):
			if prefix != "" {
				p.fail(at, "`when` cannot be inside a block")
			}
			condition := p.either()
			p.expect("{", "after the condition")
			all = append(all, whenStatement{at, *condition, p.statements("", "`when`", true)})
		case path == "task" && follows:
			topLevel("a task")
			all = append(all, p.task(at))
		case p.accept("{"):
			from := p.at
			all = append(all, p.statements(prefix+path+".", inside, true)...)
			if inside == "" {
				p.blocks = append(p.blocks, blockRange{prefix + path, from, p.at - 1})
			}
		default:
			setting := p.setting(at, start, prefix+path)
			if inside != "" && isFixed(setting.path) {
				p.fail(at, "`%s` cannot be set in %s: other tools read it without evaluating the build file", setting.path, inside)
			}
			all = append(all, setting)
		}
		p.endOfStatement()
	}
}

func (p *lynxbParser) setting(at position, from int, path string) settingStatement {
	add := p.accept("+=")
	if !add && !p.accept("=") {
		p.fail(p.pos(), "expected `=` or `{` after `%s`, found %s", path, p.found())
	}
	p.space(false)
	valueFrom := p.at
	value := p.value(true)
	return settingStatement{at, path, add, value, from, valueFrom, p.at}
}

// endOfStatement checks that a statement ends with its line or its block.
func (p *lynxbParser) endOfStatement() {
	p.space(false)
	if c := p.peek(); p.at < len(p.data) && c != '\n' && c != '}' {
		if c == ';' {
			p.fail(p.pos(), "settings end with their line, without `;`")
		}
		p.fail(p.pos(), "expected the end of the line, found %s", p.found())
	}
}

func (p *lynxbParser) task(at position) taskStatement {
	task := taskStatement{at: at, name: p.name("a name")}
	p.expect("{", "after the task's name")
	for {
		p.space(true)
		if p.at >= len(p.data) {
			p.fail(at, "task `%s` has no `}`", task.name)
		}
		if p.accept("}") {
			return task
		}
		at, from := p.pos(), p.at
		name := p.path("a setting of the task")
		p.space(false)
		if name == "run" && p.peek() == '{' {
			if task.run != nil {
				p.fail(at, "task `%s` has two `run` blocks", task.name)
			}
			task.run = p.lynxBlock()
		} else {
			task.settings = append(task.settings, p.setting(at, from, name))
		}
		p.endOfStatement()
	}
}

// lynxBlock is the code between `{` and its `}`.
func (p *lynxbParser) lynxBlock() *Code {
	open := p.pos()
	p.advance(1)
	start := p.pos()
	from := p.at
	for depth := 1; ; {
		if p.at >= len(p.data) {
			p.fail(open, "this `run` block has no `}`")
		}
		switch p.peek() {
		case '{':
			depth++
		case '}':
			if depth--; depth == 0 {
				code := &Code{p.data[from:p.at], start.line, start.column}
				p.advance(1)
				return code
			}
		}
		p.lynxToken()
	}
}

// importCode is a whole `import ... ;`.
func (p *lynxbParser) importCode(at position, from int) Code {
	for p.at < len(p.data) && p.peek() != ';' {
		p.lynxToken()
	}
	if p.at >= len(p.data) {
		p.fail(at, "this `import` has no `;`")
	}
	p.advance(1)
	return Code{p.data[from:p.at], at.line, at.column}
}

// lynxToken skips a comment, a string, a character, or anything else of Lynx code, so that
// braces inside of them do not count.
func (p *lynxbParser) lynxToken() {
	switch quote := p.peek(); {
	case p.has("//"):
		for p.at < len(p.data) && p.peek() != '\n' {
			p.advance(1)
		}
	case p.has("/*"):
		p.blockComment()
	case quote == '"' || quote == '\'':
		at := p.pos()
		p.advance(1)
		for p.peek() != quote {
			if p.at >= len(p.data) || p.peek() == '\n' {
				p.fail(at, "this %c has no end on its line", quote)
			}
			if p.peek() == '\\' && p.at+1 < len(p.data) && p.data[p.at+1] != '\n' {
				p.advance(1)
			}
			p.advance(1)
		}
		p.advance(1)
	default:
		p.advance(1)
	}
}

// value reads a value. Only the value of a setting or a `let` can be a list or a source.
func (p *lynxbParser) value(whole bool) value {
	p.space(false)
	at := p.pos()
	p.enter(at)
	defer func() { p.depth-- }()
	switch c := p.peek(); {
	case c == '"':
		return p.text()
	case '0' <= c && c <= '9':
		start := p.at
		for c := p.peek(); '0' <= c && c <= '9'; c = p.peek() {
			p.advance(1)
		}
		return numberValue{at, p.data[start:p.at]}
	case c == '[' && whole:
		return p.list()
	case isNameStart(c):
		name := p.path("a value")
		switch {
		case name == "true" || name == "false":
			return boolValue{at, name == "true"}
		case p.accept("("):
			return p.call(at, name, whole)
		}
		return nameValue{at, name}
	}
	p.fail(at, "expected a value, found %s", p.found())
	return nil
}

func (p *lynxbParser) list() value {
	list := listValue{at: p.pos()}
	p.advance(1)
	for {
		p.space(true)
		if p.accept("]") {
			return list
		}
		list.items = append(list.items, p.value(false))
		// A line break separates as well as a comma.
		p.space(false)
		if !p.accept(",") && p.peek() != '\n' && p.peek() != ']' {
			if p.at >= len(p.data) {
				p.fail(list.at, "this list has no `]`")
			}
			p.fail(p.pos(), "expected `,` or `]`, found %s", p.found())
		}
	}
}

func (p *lynxbParser) call(at position, name string, whole bool) value {
	switch {
	case name == "env":
		p.space(false)
		variable := p.plainText("the name of an environment variable")
		p.expect(")", "after the variable's name")
		env := envValue{at: at, name: variable}
		p.space(false)
		if p.accept("??") {
			env.fallback = p.value(false)
		}
		return env
	case (name == "path" || name == "git") && whole:
		p.space(true)
		source := sourceValue{at: at, kind: name, argument: p.value(false)}
		for {
			p.space(true)
			if p.accept(")") {
				return source
			}
			p.expect(",", "or `)`")
			p.space(true)
			argumentAt := p.pos()
			argument := p.name("`tag` or `commit`")
			p.expect("=", "after `"+argument+"`")
			value := p.value(false)
			switch {
			case name == "git" && argument == "tag" && source.tag == nil:
				source.tag = value
			case name == "git" && argument == "commit" && source.commit == nil:
				source.commit = value
			default:
				p.fail(argumentAt, "`%s` does not take `%s` here", name, argument)
			}
		}
	}
	p.fail(at, "`%s(...)` cannot be used here; there are `env`, and `path` and `git` for dependencies", name)
	return nil
}

// plainText is text without ${...}.
func (p *lynxbParser) plainText(what string) string {
	at := p.pos()
	if p.peek() != '"' {
		p.fail(at, "expected %s in quotes, found %s", what, p.found())
	}
	text := p.text()
	if len(text.parts) == 0 {
		p.fail(at, "expected %s, found empty text", what)
	}
	plain, ok := text.parts[0].(string)
	if !ok || len(text.parts) > 1 {
		p.fail(at, "`${...}` cannot be used for %s", what)
	}
	return plain
}

func (p *lynxbParser) text() textValue {
	text := textValue{at: p.pos()}
	long := p.accept(`"""`)
	if !long {
		p.advance(1)
	}
	var piece strings.Builder
	flush := func() {
		if piece.Len() > 0 {
			text.parts = append(text.parts, piece.String())
			piece.Reset()
		}
	}
	for {
		switch {
		case p.at >= len(p.data) || !long && p.peek() == '\n':
			p.fail(text.at, "this text has no closing quote")
		case long && p.accept(`"""`), !long && p.accept(`"`):
			flush()
			if long {
				text.parts = unindent(text.parts)
			}
			return text
		case p.accept("${"):
			flush()
			text.parts = append(text.parts, p.value(false))
			p.expect("}", "after the value")
		case p.peek() == '\\':
			piece.WriteString(p.escape())
		case p.accept("\r\n"):
			piece.WriteByte('\n')
		default:
			piece.WriteByte(p.peek())
			p.advance(1)
		}
	}
}

// escape reads one of Lynx's escape sequences (Specification §3.5), or `\$`.
func (p *lynxbParser) escape() string {
	at := p.pos()
	p.advance(1)
	c := p.peek()
	if i := strings.IndexByte(`nrt0\'"$`, c); i >= 0 && p.at < len(p.data) {
		p.advance(1)
		return "\n\r\t\x00\\'\"$"[i : i+1]
	}
	if p.accept("u{") {
		var r rune
		digits := 0
		for ; digits < 7; digits++ {
			digit := strings.IndexByte("0123456789abcdef", p.peek()|0x20)
			if digit < 0 || p.at >= len(p.data) {
				break
			}
			r = r*16 + rune(digit)
			p.advance(1)
		}
		if digits > 0 && digits < 7 && utf8.ValidRune(r) && p.accept("}") {
			return string(r)
		}
	}
	p.fail(at, "unknown escape sequence; there are \\n, \\r, \\t, \\0, \\\\, \\', \\\", \\$, and \\u{...}")
	return ""
}

// unindent removes a line break right after the opening quotes, the last line when it has
// only spaces before the closing ones, and the indentation that all lines share.
func unindent(parts []any) []any {
	if len(parts) == 0 {
		return parts
	}
	if first, ok := parts[0].(string); ok {
		parts[0] = strings.TrimPrefix(first, "\n")
	}
	last := len(parts) - 1
	closing := ""
	hasClosing := false
	if text, ok := parts[last].(string); ok {
		if i := strings.LastIndexByte(text, '\n'); i >= 0 && strings.Trim(text[i+1:], " \t") == "" {
			closing, hasClosing = text[i+1:], true
			parts[last] = text[:i]
		}
	}
	// The lines, with a mark where a value stands, to measure their indentation.
	var whole strings.Builder
	for _, part := range parts {
		if text, ok := part.(string); ok {
			whole.WriteString(text)
		} else {
			whole.WriteByte('$')
		}
	}
	shared := -1
	for line := range strings.SplitSeq(whole.String(), "\n") {
		if content := strings.TrimLeft(line, " \t"); content != "" {
			if indent := len(line) - len(content); shared < 0 || indent < shared {
				shared = indent
			}
		}
	}
	if hasClosing && len(closing) < shared {
		shared = len(closing)
	}
	if shared <= 0 {
		return parts
	}
	lineStart := true
	for i, part := range parts {
		text, ok := part.(string)
		if !ok {
			lineStart = false
			continue
		}
		lines := strings.Split(text, "\n")
		for j, line := range lines {
			if j > 0 || lineStart {
				lines[j] = line[min(shared, len(line)-len(strings.TrimLeft(line, " \t"))):]
			}
		}
		parts[i] = strings.Join(lines, "\n")
		lineStart = strings.HasSuffix(text, "\n")
	}
	return parts
}

// either is one or more conditions with `||`; `&&` binds tighter.
func (p *lynxbParser) either() *condition {
	return p.conditions("||", func() *condition { return p.conditions("&&", p.comparison) })
}

func (p *lynxbParser) conditions(operator string, next func() *condition) *condition {
	first := next()
	for {
		p.space(false)
		at := p.pos()
		if !p.accept(operator) {
			return first
		}
		first = &condition{at: at, operator: operator, first: first, rest: next()}
	}
}

func (p *lynxbParser) comparison() *condition {
	left := p.value(false)
	p.space(false)
	at := p.pos()
	for _, operator := range []string{"==", "!="} {
		if p.accept(operator) {
			return &condition{at: at, operator: operator, left: left, right: p.value(false)}
		}
	}
	p.fail(at, "expected `==` or `!=`, found %s", p.found())
	return nil
}

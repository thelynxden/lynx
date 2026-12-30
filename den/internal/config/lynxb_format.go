package config

import (
	"fmt"
	"strings"
	"unicode/utf8"
)

// FormatLynxb formats a build file: four spaces for each level, one space around operators,
// and at most one blank line. Comments behind settings line up when their lines are next to
// each other. Line breaks stay where they are, as does text over several lines; the code of
// a `run` block moves as a whole. The file has to be valid.
func FormatLynxb(path string, data []byte) ([]byte, error) {
	if _, err := parseLynxb(path, data); err != nil {
		return nil, err
	}
	text := strings.ReplaceAll(strings.TrimPrefix(string(data), "\ufeff"), "\r\n", "\n")
	mark := commentMark
	if strings.Contains(text, mark) {
		mark = " "
	}
	tokens, err := lynxbTokens(path, text)
	if err != nil {
		return nil, err
	}
	out := alignComments(formatTokens(tokens, mark), mark != commentMark)
	// Formatting changes only spaces and line breaks.
	if strings.Join(strings.Fields(out), "") != strings.Join(strings.Fields(text), "") {
		return nil, fmt.Errorf("%s cannot be formatted; please report this as a bug in Den", path)
	}
	if _, err := parseLynxb(path, []byte(out)); err != nil {
		return nil, fmt.Errorf("%s cannot be formatted; please report this as a bug in Den (%w)", path, err)
	}
	if strings.Contains(string(data), "\r\n") {
		out = strings.ReplaceAll(out, "\n", "\r\n")
	}
	return []byte(out), nil
}

type tokenKind int

const (
	wordToken tokenKind = iota
	symbolToken
	// textToken is text in quotes, and importToken a whole import: both stay as they are.
	textToken
	importToken
	commentToken
	// codeToken is what is between the braces of a `run` block.
	codeToken
	lineToken
)

type token struct {
	kind tokenKind
	text string
}

// lynxbTokens splits a valid build file.
func lynxbTokens(path, text string) (tokens []token, err error) {
	defer recoverError(&err)
	p := &lynxbParser{file: path, data: text, line: 1, column: 1}
	add := func(kind tokenKind, from int) { tokens = append(tokens, token{kind, text[from:p.at]}) }
	// starts says whether the next token starts a statement.
	starts := func() bool {
		if len(tokens) == 0 {
			return true
		}
		last := tokens[len(tokens)-1]
		return last.kind == lineToken || last.text == "{"
	}
	for p.at < len(text) {
		from := p.at
		switch c := p.peek(); {
		case c == '\n':
			p.advance(1)
			add(lineToken, from)
		case c == ' ' || c == '\t' || c == '\r':
			p.advance(1)
		case p.has("//") || p.has("/*"):
			p.lynxToken()
			add(commentToken, from)
		case c == '"':
			p.text()
			add(textToken, from)
		case isNamePart(c):
			first := starts()
			for isNamePart(p.peek()) {
				p.advance(1)
			}
			word := text[from:p.at]
			rest := strings.TrimLeft(text[p.at:], " \t")
			if first && word == "import" && rest != "" && (isNameStart(rest[0]) || rest[0] == '{' || rest[0] == '*') {
				p.importCode(p.pos(), from)
				add(importToken, from)
				continue
			}
			add(wordToken, from)
			if first && word == "run" && strings.HasPrefix(rest, "{") {
				p.space(false)
				code := p.lynxBlock()
				tokens = append(tokens, token{symbolToken, "{"}, token{codeToken, code.Text}, token{symbolToken, "}"})
			}
		default:
			length := 1
			for _, operator := range []string{"==", "!=", "+=", "&&", "||", "??"} {
				if p.has(operator) {
					length = 2
				}
			}
			p.advance(length)
			add(symbolToken, from)
		}
	}
	return tokens, nil
}

const formatIndent = "    "

// commentMark stands before a comment that is behind something else, until alignComments.
const commentMark = "\x00"

// alignComments puts the marked comments of lines next to each other into one column. A file
// that has the mark itself gets one space.
func alignComments(text string, inUse bool) string {
	if inUse {
		return text
	}
	lines := strings.Split(text, "\n")
	for i := 0; i < len(lines); i++ {
		end, width := i, 0
		for ; end < len(lines) && strings.Contains(lines[end], commentMark); end++ {
			before, _, _ := strings.Cut(lines[end], commentMark)
			width = max(width, utf8.RuneCountInString(before))
		}
		for ; i < end; i++ {
			before, comment, _ := strings.Cut(lines[i], commentMark)
			lines[i] = before + strings.Repeat(" ", width-utf8.RuneCountInString(before)+1) + comment
		}
	}
	return strings.Join(lines, "\n")
}

func formatTokens(tokens []token, mark string) string {
	var out strings.Builder
	var line []token
	depth, blank := 0, false
	opened := true // nothing but an opening brace or the file's start is above
	flush := func() {
		if len(line) == 0 {
			blank = true
			return
		}
		closers := 0
		for closers < len(line) && line[closers].kind == symbolToken && strings.Contains("}])", line[closers].text) {
			closers++
		}
		level := max(0, depth-closers)
		if blank && !opened && closers == 0 {
			out.WriteString("\n")
		}
		blank = false
		out.WriteString(strings.Repeat(formatIndent, level))
		for i, t := range line {
			switch {
			case i > 0 && i == len(line)-1 && strings.HasPrefix(t.text, "//") && t.kind == commentToken:
				out.WriteString(mark)
			case i > 0 && spaceBetween(line[i-1], t):
				out.WriteByte(' ')
			}
			if t.kind == codeToken {
				writeCode(&out, t.text, max(0, depth+opens(line[:i])-1))
			} else {
				out.WriteString(t.text)
			}
		}
		out.WriteByte('\n')
		depth = max(0, depth+opens(line))
		last := line[len(line)-1]
		opened = last.kind == symbolToken && strings.Contains("{[(", last.text)
		line = nil
	}
	for _, t := range tokens {
		if t.kind == lineToken {
			flush()
		} else {
			line = append(line, t)
		}
	}
	if len(line) > 0 {
		flush()
	}
	return out.String()
}

// opens counts the brackets that a part of a line opens and does not close.
func opens(line []token) int {
	count := 0
	for _, t := range line {
		if t.kind == symbolToken {
			switch t.text {
			case "{", "[", "(":
				count++
			case "}", "]", ")":
				count--
			}
		}
	}
	return count
}

func spaceBetween(left, right token) bool {
	if left.kind == codeToken || right.kind == codeToken {
		return false // writeCode has its own
	}
	if right.kind == commentToken || left.kind == commentToken {
		return true
	}
	if right.kind == symbolToken && strings.Contains(",)].(", right.text) {
		return false
	}
	return left.kind != symbolToken || !strings.Contains("([.", left.text)
}

// writeCode writes the code of a `run` block, whose braces are at `level`: on their line, or
// on lines of its own with the indentation that it has within itself.
func writeCode(out *strings.Builder, code string, level int) {
	lines := strings.Split(code, "\n")
	if len(lines) == 1 {
		out.WriteByte(' ')
		if code = strings.TrimSpace(code); code != "" {
			out.WriteString(code + " ")
		}
		return
	}
	shared := -1
	for _, line := range lines[1:] {
		if content := strings.TrimLeft(line, " \t"); content != "" && (shared < 0 || len(line)-len(content) < shared) {
			shared = len(line) - len(content)
		}
	}
	base := strings.Repeat(formatIndent, level+1)
	var kept []string
	for i, line := range lines {
		line = strings.TrimRight(line, " \t")
		if i == 0 {
			line = strings.TrimLeft(line, " \t")
		} else if line != "" {
			line = line[shared:]
		}
		if line != "" {
			line = base + line
		}
		if line == "" && (len(kept) == 0 || kept[len(kept)-1] == "") {
			continue
		}
		kept = append(kept, line)
	}
	for len(kept) > 0 && kept[len(kept)-1] == "" {
		kept = kept[:len(kept)-1]
	}
	out.WriteByte('\n')
	for _, line := range kept {
		out.WriteString(line + "\n")
	}
	out.WriteString(strings.Repeat(formatIndent, level))
}

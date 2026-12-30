package config

import (
	"fmt"
	"slices"
	"strings"
)

// Den's own settings are a file in the form of a build file that has only `name = value`
// lines, with text or a word as the value. Edits leave its comments and layout as they are.

// KeyValue is a setting of such a file, and where its value is.
type KeyValue struct {
	Name, Value  string
	Line, Column int
}

func openKeyValues(path string, data []byte) (*lynxbText, []KeyValue, error) {
	parser, statements, err := readLynxb(path, data)
	if err != nil {
		return nil, nil, err
	}
	text := &lynxbText{parser, statements, "\n"}
	if strings.Contains(parser.data, "\r\n") {
		text.newline = "\r\n"
	}
	var all []KeyValue
	for _, statement := range statements {
		s, ok := statement.(settingStatement)
		if !ok || s.add {
			return nil, nil, &Error{File: path, Message: "this file has only lines such as `color = never`"}
		}
		at := s.value.pos()
		found := KeyValue{Name: s.path, Line: at.line, Column: at.column}
		switch v := s.value.(type) {
		case nameValue:
			found.Value = v.name
		case textValue:
			for _, part := range v.parts {
				piece, ok := part.(string)
				if !ok {
					return nil, nil, &Error{File: path, Line: at.line, Column: at.column, Message: "`${...}` cannot be used here"}
				}
				found.Value += piece
			}
		default:
			return nil, nil, &Error{File: path, Line: at.line, Column: at.column, Message: fmt.Sprintf("`%s` needs a word, or text in quotes", s.path)}
		}
		all = append(all, found)
	}
	return text, all, nil
}

// ReadKeyValues reads such a file; `path` names it in errors.
func ReadKeyValues(path string, data []byte) ([]KeyValue, error) {
	_, all, err := openKeyValues(path, data)
	return all, err
}

// SetKeyValue changes a setting, or adds it at the end. `word` writes the value without
// quotes.
func SetKeyValue(path string, data []byte, name, value string, word bool) ([]byte, error) {
	t, _, err := openKeyValues(path, data)
	if err != nil {
		return nil, err
	}
	if !word {
		value = quoted(value)
	}
	// The last one counts, when the file has several.
	for _, statement := range slices.Backward(t.statements) {
		if s := statement.(settingStatement); s.path == name {
			return t.replace(s.valueFrom, s.to, value), nil
		}
	}
	content := strings.TrimRight(t.data, " \t\r\n")
	if content != "" {
		content += t.newline
	}
	return []byte(content + name + " = " + value + t.newline), nil
}

// UnsetKeyValue removes a setting, everywhere in the file.
func UnsetKeyValue(path string, data []byte, name string) ([]byte, error) {
	for {
		t, _, err := openKeyValues(path, data)
		if err != nil {
			return nil, err
		}
		i := slices.IndexFunc(t.statements, func(statement any) bool { return statement.(settingStatement).path == name })
		if i < 0 {
			return data, nil
		}
		data = t.removeLine(t.statements[i].(settingStatement))
	}
}

// DidYouMean is "; did you mean `x`?" when a known name is close to `name`, or "".
func DidYouMean(name string, known []string) string { return suggestion(name, known) }

// OrList is "`a`, `b`, or `c`".
func OrList(names []string) string { return orList(names) }

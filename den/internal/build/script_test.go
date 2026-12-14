package build

import (
	"strings"
	"testing"

	"github.com/thelynxden/lynx/den/internal/config"
)

func names(tasks []config.Task) string {
	var out []string
	for _, task := range tasks {
		out = append(out, task.Name)
	}
	return strings.Join(out, " ")
}

func TestOrder(t *testing.T) {
	tasks := []config.Task{
		{Name: "package", DependsOn: []string{"compile", "docs"}},
		{Name: "compile", DependsOn: []string{"generate"}},
		{Name: "docs"},
		{Name: "generate"},
	}
	ordered, err := order(tasks)
	if err != nil || names(ordered) != "generate compile docs package" {
		t.Fatalf("got %q, %v", names(ordered), err)
	}
}

func TestOrderErrors(t *testing.T) {
	cases := map[string][]config.Task{
		"cycle: a -> b -> c -> a": {
			{Name: "a", DependsOn: []string{"b"}},
			{Name: "b", DependsOn: []string{"c"}},
			{Name: "c", DependsOn: []string{"a"}},
		},
		"cycle: a -> a": {{Name: "a", DependsOn: []string{"a"}}},
		"`a` depends on `x`, which is not a task": {{Name: "a", DependsOn: []string{"x"}}},
		"`a` is registered twice":                 {{Name: "a"}, {Name: "a"}},
	}
	for want, tasks := range cases {
		if _, err := order(tasks); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("want %q, got %v", want, err)
		}
	}
}

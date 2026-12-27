package main

import (
	"testing"
	"time"
)

func TestParseCronInvalid(t *testing.T) {
	bad := []string{
		"",
		"* * * *",
		"* * * * * *",
		"60 * * * *",
		"* 24 * * *",
		"* * 0 * *",
		"* * 32 * *",
		"* * * 13 *",
		"* * * 0 *",
		"* * * * 8",
		"*/0 * * * *",
		"5-1 * * * *",
		"a * * * *",
		"1,,2 * * * *",
		"*/x * * * *",
	}
	for _, expr := range bad {
		if _, err := parseCron(expr); err == nil {
			t.Fatalf("parseCron(%q) succeeded, want error", expr)
		}
	}
}

func TestCronScheduleNext(t *testing.T) {
	loc := time.UTC
	mustParse := func(expr string) cronSchedule {
		t.Helper()
		s, err := parseCron(expr)
		if err != nil {
			t.Fatalf("parseCron(%q): %v", expr, err)
		}
		return s
	}
	cases := []struct {
		name  string
		expr  string
		after time.Time
		want  time.Time
	}{
		{
			name:  "every-15-minutes",
			expr:  "*/15 * * * *",
			after: time.Date(2026, 12, 27, 10, 7, 30, 0, loc),
			want:  time.Date(2026, 12, 27, 10, 15, 0, 0, loc),
		},
		{
			name:  "weekday-monday-9",
			expr:  "0 9 * * 1-5",
			after: time.Date(2026, 12, 25, 10, 0, 0, 0, loc), // Friday
			want:  time.Date(2026, 12, 28, 9, 0, 0, 0, loc),  // Monday
		},
		{
			name:  "dom-dow-or-semantics",
			expr:  "0 0 13 * 5",
			after: time.Date(2026, 1, 1, 0, 0, 0, 0, loc), // Thursday
			want:  time.Date(2026, 1, 2, 0, 0, 0, 0, loc), // Friday matches DOW
		},
		{
			name:  "sunday-zero",
			expr:  "0 0 * * 0",
			after: time.Date(2026, 12, 26, 12, 0, 0, 0, loc),
			want:  time.Date(2026, 12, 27, 0, 0, 0, 0, loc),
		},
		{
			name:  "sunday-seven",
			expr:  "0 0 * * 7",
			after: time.Date(2026, 12, 26, 12, 0, 0, 0, loc),
			want:  time.Date(2026, 12, 27, 0, 0, 0, 0, loc),
		},
		{
			name:  "strictly-after-input",
			expr:  "* * * * *",
			after: time.Date(2026, 12, 27, 10, 15, 0, 0, loc),
			want:  time.Date(2026, 12, 27, 10, 16, 0, 0, loc),
		},
		{
			name:  "impossible-feb-31",
			expr:  "0 0 31 2 *",
			after: time.Date(2026, 1, 1, 0, 0, 0, 0, loc),
			want:  time.Time{},
		},
		{
			name:  "star-step-dom-unrestricted-with-dow",
			expr:  "0 0 */1 * 1",
			after: time.Date(2026, 12, 29, 0, 0, 0, 0, loc), // Tuesday
			want:  time.Date(2027, 1, 4, 0, 0, 0, 0, loc),   // Monday
		},
		{
			name:  "star-step-dom-restricted-with-dow",
			expr:  "0 0 */2 * 1",
			after: time.Date(2026, 12, 29, 0, 0, 0, 0, loc), // Tuesday
			want:  time.Date(2027, 1, 11, 0, 0, 0, 0, loc),  // odd day + Monday
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			got := mustParse(tc.expr).Next(tc.after)
			if !got.Equal(tc.want) {
				t.Fatalf("Next(%s) = %s, want %s", tc.after.Format(time.RFC3339), got.Format(time.RFC3339), tc.want.Format(time.RFC3339))
			}
		})
	}
}

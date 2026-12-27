package main

import (
	"errors"
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"

	"github.com/dop251/goja"
)

type timerSpec struct {
	kind     string // "every" or "cron"
	interval time.Duration
	schedule cronSchedule
	expr     string
	desc     string
	handler  goja.Callable
}

type cronField struct {
	mask uint64
	star bool
}

type cronSchedule struct {
	minute cronField
	hour   cronField
	dom    cronField
	month  cronField
	dow    cronField
}

func parseCron(expr string) (cronSchedule, error) {
	fields := strings.Fields(strings.TrimSpace(expr))
	if len(fields) != 5 {
		return cronSchedule{}, fmt.Errorf("cron 表达式需要 5 个字段: %q", expr)
	}
	minute, err := parseCronField(fields[0], 0, 59, false)
	if err != nil {
		return cronSchedule{}, fmt.Errorf("cron 分字段 %q: %w", fields[0], err)
	}
	hour, err := parseCronField(fields[1], 0, 23, false)
	if err != nil {
		return cronSchedule{}, fmt.Errorf("cron 时字段 %q: %w", fields[1], err)
	}
	dom, err := parseCronField(fields[2], 1, 31, false)
	if err != nil {
		return cronSchedule{}, fmt.Errorf("cron 日字段 %q: %w", fields[2], err)
	}
	month, err := parseCronField(fields[3], 1, 12, false)
	if err != nil {
		return cronSchedule{}, fmt.Errorf("cron 月字段 %q: %w", fields[3], err)
	}
	dow, err := parseCronField(fields[4], 0, 7, true)
	if err != nil {
		return cronSchedule{}, fmt.Errorf("cron 周字段 %q: %w", fields[4], err)
	}
	return cronSchedule{minute: minute, hour: hour, dom: dom, month: month, dow: dow}, nil
}

func parseCronField(field string, min, max int, sundayAlias bool) (cronField, error) {
	if field == "*" {
		var mask uint64
		for v := min; v <= max; v++ {
			if sundayAlias && v == 7 {
				continue
			}
			mask |= 1 << uint(v)
		}
		return cronField{mask: mask, star: true}, nil
	}
	var mask uint64
	for _, part := range strings.Split(field, ",") {
		if part == "" {
			return cronField{}, errors.New("空列表项")
		}
		base := part
		step := 1
		hasStep := false
		if strings.Contains(part, "/") {
			pieces := strings.Split(part, "/")
			if len(pieces) != 2 {
				return cronField{}, fmt.Errorf("步长格式无效: %q", part)
			}
			base = pieces[0]
			n, err := strconv.Atoi(pieces[1])
			if err != nil || n <= 0 {
				return cronField{}, fmt.Errorf("步长无效: %q", part)
			}
			step = n
			hasStep = true
		}
		var lo, hi int
		switch {
		case base == "*":
			lo, hi = min, max
		case strings.Contains(base, "-"):
			pieces := strings.Split(base, "-")
			if len(pieces) != 2 {
				return cronField{}, fmt.Errorf("范围格式无效: %q", part)
			}
			a, errA := strconv.Atoi(pieces[0])
			b, errB := strconv.Atoi(pieces[1])
			if errA != nil || errB != nil || a > b {
				return cronField{}, fmt.Errorf("范围无效: %q", part)
			}
			lo, hi = a, b
		default:
			v, err := strconv.Atoi(base)
			if err != nil {
				return cronField{}, fmt.Errorf("数值无效: %q", part)
			}
			lo, hi = v, v
			if hasStep {
				hi = max
			}
		}
		if lo < min || hi > max {
			return cronField{}, fmt.Errorf("超出范围 %d-%d: %q", min, max, part)
		}
		for v := lo; v <= hi; v += step {
			if sundayAlias && v == 7 {
				mask |= 1 << 0
			} else {
				mask |= 1 << uint(v)
			}
		}
	}
	return cronField{mask: mask, star: strings.HasPrefix(field, "*")}, nil
}

func (f cronField) has(v int) bool {
	return v >= 0 && v < 64 && (f.mask&(1<<uint(v))) != 0
}

func (s cronSchedule) dayMatches(t time.Time) bool {
	domOK := s.dom.has(t.Day())
	dowOK := s.dow.has(int(t.Weekday()))
	if s.dom.star || s.dow.star {
		return domOK && dowOK
	}
	return domOK || dowOK
}

func (s cronSchedule) Next(after time.Time) time.Time {
	loc := after.Location()
	t := time.Date(after.Year(), after.Month(), after.Day(), after.Hour(), after.Minute(), 0, 0, loc).Add(time.Minute)
	limit := after.AddDate(8, 0, 0)
	for t.Before(limit) {
		if !s.month.has(int(t.Month())) {
			t = time.Date(t.Year(), t.Month()+1, 1, 0, 0, 0, 0, loc)
			continue
		}
		if !s.dayMatches(t) {
			t = time.Date(t.Year(), t.Month(), t.Day()+1, 0, 0, 0, 0, loc)
			continue
		}
		if !s.hour.has(t.Hour()) {
			t = time.Date(t.Year(), t.Month(), t.Day(), t.Hour()+1, 0, 0, 0, loc)
			continue
		}
		if !s.minute.has(t.Minute()) {
			t = t.Add(time.Minute)
			continue
		}
		return t
	}
	return time.Time{}
}

func validateEveryMS(ms float64) (time.Duration, error) {
	if math.IsNaN(ms) || math.IsInf(ms, 0) || math.Trunc(ms) != ms || ms < 1 {
		return 0, fmt.Errorf("every 间隔必须是大于等于 1 的整数毫秒")
	}
	if ms > float64(math.MaxInt64)/float64(time.Millisecond) {
		return 0, fmt.Errorf("every 间隔过大")
	}
	return time.Duration(int64(ms)) * time.Millisecond, nil
}

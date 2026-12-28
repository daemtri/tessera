package main

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"os"
	"strings"
	"sync"
	"time"

	"github.com/glebarez/sqlite"
	"gorm.io/driver/mysql"
	"gorm.io/driver/postgres"
	"gorm.io/gorm"
	gormlogger "gorm.io/gorm/logger"
)

type runtimeDB struct {
	cfg    SiteDatabaseConfig
	siteID string
	log    *slog.Logger
	mu     sync.Mutex
	db     *gorm.DB
	closed bool
}

func newRuntimeDB(cfg *SiteDatabaseConfig, siteID string, log *slog.Logger) *runtimeDB {
	if cfg == nil {
		return nil
	}
	if log == nil {
		log = slog.Default()
	}
	c := *cfg
	c.Driver = strings.ToLower(strings.TrimSpace(c.Driver))
	if strings.TrimSpace(c.DSNEnv) == "" {
		c.DSNEnv = "XINFU_DB_DSN"
	}
	if c.MaxOpenConns <= 0 {
		c.MaxOpenConns = 10
	}
	if c.MaxIdleConns < 0 {
		c.MaxIdleConns = 0
	}
	if strings.TrimSpace(c.ConnMaxLifetime) == "" {
		c.ConnMaxLifetime = "30m"
	}
	if strings.TrimSpace(c.ConnMaxIdleTime) == "" {
		c.ConnMaxIdleTime = "5m"
	}
	return &runtimeDB{cfg: c, siteID: siteID, log: log}
}

func newDBDialector(driver, dsn string) (gorm.Dialector, error) {
	switch strings.ToLower(strings.TrimSpace(driver)) {
	case "mysql":
		return mysql.New(mysql.Config{DSN: dsn, SkipInitializeWithVersion: true}), nil
	case "postgres":
		return postgres.Open(dsn), nil
	case "sqlite":
		return sqlite.Open(dsn), nil
	default:
		return nil, fmt.Errorf("不支持的数据库驱动 %q", driver)
	}
}

func (d *runtimeDB) open() (*gorm.DB, error) {
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.closed {
		return nil, errors.New("数据库已关闭")
	}
	if d.db != nil {
		return d.db, nil
	}
	dsn := strings.TrimSpace(os.Getenv(d.cfg.DSNEnv))
	if dsn == "" {
		return nil, fmt.Errorf("数据库 DSN 环境变量 %s 未设置", d.cfg.DSNEnv)
	}
	dialector, err := newDBDialector(d.cfg.Driver, dsn)
	if err != nil {
		return nil, err
	}
	gdb, err := gorm.Open(dialector, &gorm.Config{
		Logger:               gormlogger.Default.LogMode(gormlogger.Silent),
		DisableAutomaticPing: true,
	})
	if err != nil {
		return nil, fmt.Errorf("打开数据库失败: %w", err)
	}
	sqlDB, err := gdb.DB()
	if err != nil {
		return nil, fmt.Errorf("获取数据库连接池失败: %w", err)
	}
	sqlDB.SetMaxOpenConns(d.cfg.MaxOpenConns)
	sqlDB.SetMaxIdleConns(d.cfg.MaxIdleConns)
	sqlDB.SetConnMaxLifetime(parseDBDuration(d.cfg.ConnMaxLifetime, 30*time.Minute))
	sqlDB.SetConnMaxIdleTime(parseDBDuration(d.cfg.ConnMaxIdleTime, 5*time.Minute))
	d.db = gdb
	return gdb, nil
}

func parseDBDuration(raw string, def time.Duration) time.Duration {
	d, err := time.ParseDuration(strings.TrimSpace(raw))
	if err != nil || d < 0 {
		return def
	}
	return d
}

func (d *runtimeDB) close() {
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.closed {
		return
	}
	d.closed = true
	if d.db != nil {
		if sqlDB, err := d.db.DB(); err == nil && sqlDB != nil {
			_ = sqlDB.Close()
		}
		d.db = nil
	}
}

func (d *runtimeDB) withContext(ctx context.Context) (*gorm.DB, error) {
	gdb, err := d.open()
	if err != nil {
		return nil, err
	}
	return gdb.WithContext(ctx), nil
}

type dbWhere struct {
	clause string
	args   []any
	cond   map[string]any
}

type dbChain struct {
	table   string
	wheres  []dbWhere
	selects []string
	orders  []string
	limit   *int
	offset  *int
}

func (c dbChain) clone() dbChain {
	nc := c
	nc.wheres = append([]dbWhere(nil), c.wheres...)
	nc.selects = append([]string(nil), c.selects...)
	nc.orders = append([]string(nil), c.orders...)
	if c.limit != nil {
		v := *c.limit
		nc.limit = &v
	}
	if c.offset != nil {
		v := *c.offset
		nc.offset = &v
	}
	return nc
}

func dbApplyChain(base *gorm.DB, chain dbChain) *gorm.DB {
	q := base.Table(chain.table)
	for _, w := range chain.wheres {
		if w.clause != "" {
			q = q.Where(w.clause, w.args...)
		} else if len(w.cond) > 0 {
			q = q.Where(w.cond)
		}
	}
	if len(chain.selects) > 0 {
		q = q.Select(strings.Join(chain.selects, ", "))
	}
	for _, order := range chain.orders {
		q = q.Order(order)
	}
	if chain.limit != nil {
		q = q.Limit(*chain.limit)
	}
	if chain.offset != nil {
		q = q.Offset(*chain.offset)
	}
	return q
}

func normalizeDBValue(v any) any {
	switch x := v.(type) {
	case nil:
		return nil
	case time.Time:
		return x.UTC().Format(time.RFC3339Nano)
	case []byte:
		return string(x)
	case int:
		return int64(x)
	case int8:
		return int64(x)
	case int16:
		return int64(x)
	case int32:
		return int64(x)
	case uint:
		if uint64(x) <= math.MaxInt64 {
			return int64(x)
		}
		return float64(x)
	case uint8:
		return int64(x)
	case uint16:
		return int64(x)
	case uint32:
		return int64(x)
	case uint64:
		if x <= math.MaxInt64 {
			return int64(x)
		}
		return float64(x)
	case float32:
		return float64(x)
	default:
		return v
	}
}

func normalizeDBRows(rows []map[string]any) []map[string]any {
	out := make([]map[string]any, len(rows))
	for i, row := range rows {
		if row == nil {
			out[i] = map[string]any{}
			continue
		}
		m := make(map[string]any, len(row))
		for k, v := range row {
			m[k] = normalizeDBValue(v)
		}
		out[i] = m
	}
	return out
}

func dbFind(base *gorm.DB, chain dbChain) (any, error) {
	var rows []map[string]any
	if err := dbApplyChain(base, chain).Find(&rows).Error; err != nil {
		return nil, err
	}
	return normalizeDBRows(rows), nil
}

func dbFirst(base *gorm.DB, chain dbChain) (any, error) {
	var rows []map[string]any
	if err := dbApplyChain(base, chain).Limit(1).Find(&rows).Error; err != nil {
		return nil, err
	}
	rows = normalizeDBRows(rows)
	if len(rows) == 0 {
		return nil, nil
	}
	return rows[0], nil
}

func dbCount(base *gorm.DB, chain dbChain) (any, error) {
	var count int64
	if err := dbApplyChain(base, chain).Count(&count).Error; err != nil {
		return nil, err
	}
	return count, nil
}

func dbPluck(base *gorm.DB, chain dbChain, column string) (any, error) {
	var values []any
	if err := dbApplyChain(base, chain).Pluck(column, &values).Error; err != nil {
		return nil, err
	}
	out := make([]any, len(values))
	for i, v := range values {
		out[i] = normalizeDBValue(v)
	}
	return out, nil
}

func dbCreate(base *gorm.DB, chain dbChain, records []map[string]any) (any, error) {
	if chain.table == "" {
		return nil, errors.New("create 需要先调用 table")
	}
	if len(records) == 0 {
		return nil, errors.New("create 记录不能为空")
	}
	var affected int64
	for _, rec := range records {
		if len(rec) == 0 {
			return nil, errors.New("create 记录不能为空对象")
		}
		res := base.Table(chain.table).Create(rec)
		if res.Error != nil {
			return nil, res.Error
		}
		affected += res.RowsAffected
	}
	return map[string]any{"rowsAffected": affected}, nil
}

func dbUpdate(base *gorm.DB, chain dbChain, values map[string]any) (any, error) {
	if chain.table == "" {
		return nil, errors.New("update 需要先调用 table")
	}
	if len(chain.wheres) == 0 {
		return nil, errors.New("update 必须指定 where 条件")
	}
	if len(values) == 0 {
		return nil, errors.New("update 内容不能为空")
	}
	res := dbApplyChain(base, chain).Updates(values)
	if res.Error != nil {
		return nil, res.Error
	}
	return map[string]any{"rowsAffected": res.RowsAffected}, nil
}

func dbDelete(base *gorm.DB, chain dbChain) (any, error) {
	if chain.table == "" {
		return nil, errors.New("delete 需要先调用 table")
	}
	if len(chain.wheres) == 0 {
		return nil, errors.New("delete 必须指定 where 条件")
	}
	res := dbApplyChain(base, chain).Delete(&map[string]any{})
	if res.Error != nil {
		return nil, res.Error
	}
	return map[string]any{"rowsAffected": res.RowsAffected}, nil
}

func dbRaw(base *gorm.DB, sqlText string, args []any) (any, error) {
	var rows []map[string]any
	if err := base.Raw(sqlText, args...).Scan(&rows).Error; err != nil {
		return nil, err
	}
	return normalizeDBRows(rows), nil
}

func dbExec(base *gorm.DB, sqlText string, args []any) (any, error) {
	res := base.Exec(sqlText, args...)
	if res.Error != nil {
		return nil, res.Error
	}
	return map[string]any{"rowsAffected": res.RowsAffected}, nil
}

package main

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"os"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/glebarez/sqlite"
	"gorm.io/driver/mysql"
	"gorm.io/driver/postgres"
	"gorm.io/gorm"
	gormlogger "gorm.io/gorm/logger"
)

type runtimeDatabases struct {
	siteID      string
	log         *slog.Logger
	conns       map[string]*dbConnection
	defaultName string
	namesList   []string
	closed      atomic.Bool
}

type dbPool struct {
	envName string
	mu      sync.Mutex
	db      *gorm.DB
}

type dbConnection struct {
	name      string
	cfg       SiteDatabaseConfig
	siteID    string
	log       *slog.Logger
	closed    atomic.Bool
	writePool *dbPool
	readPools []*dbPool
	nextRead  atomic.Uint64
}

func normalizeSiteDatabaseConfig(cfg *SiteDatabaseConfig) SiteDatabaseConfig {
	c := *cfg
	c.Driver = strings.ToLower(strings.TrimSpace(c.Driver))
	if strings.TrimSpace(c.DSNEnv) == "" {
		c.DSNEnv = "XINFU_DB_DSN"
	}
	c.DSNEnv = strings.TrimSpace(c.DSNEnv)
	if len(c.ReadDSNEnvs) > 0 {
		envs := make([]string, 0, len(c.ReadDSNEnvs))
		for _, env := range c.ReadDSNEnvs {
			env = strings.TrimSpace(env)
			if env != "" {
				envs = append(envs, env)
			}
		}
		c.ReadDSNEnvs = envs
	}
	if c.MaxOpenConns <= 0 {
		c.MaxOpenConns = 10
	}
	if c.MaxIdleConns < 0 {
		c.MaxIdleConns = 0
	}
	if c.MaxIdleConns > c.MaxOpenConns {
		c.MaxIdleConns = c.MaxOpenConns
	}
	if strings.TrimSpace(c.ConnMaxLifetime) == "" {
		c.ConnMaxLifetime = "30m"
	}
	if strings.TrimSpace(c.ConnMaxIdleTime) == "" {
		c.ConnMaxIdleTime = "5m"
	}
	return c
}

func newRuntimeDatabases(cfgs map[string]*SiteDatabaseConfig, siteID string, log *slog.Logger) *runtimeDatabases {
	if len(cfgs) == 0 {
		return nil
	}
	if log == nil {
		log = slog.Default()
	}
	names := make([]string, 0, len(cfgs))
	for name := range cfgs {
		if cfgs[name] != nil {
			names = append(names, name)
		}
	}
	if len(names) == 0 {
		return nil
	}
	sort.Strings(names)
	m := &runtimeDatabases{
		siteID:    siteID,
		log:       log,
		conns:     make(map[string]*dbConnection, len(names)),
		namesList: names,
	}
	for _, name := range names {
		if !databaseNameRe.MatchString(name) || reservedDatabaseNames[name] {
			if log != nil {
				log.Error("数据库连接名无效，已忽略", "site", siteID, "name", name)
			}
			continue
		}
		cfg := normalizeSiteDatabaseConfig(cfgs[name])
		conn := &dbConnection{
			name:      name,
			cfg:       cfg,
			siteID:    siteID,
			log:       log,
			writePool: &dbPool{envName: cfg.DSNEnv},
		}
		for _, env := range cfg.ReadDSNEnvs {
			conn.readPools = append(conn.readPools, &dbPool{envName: env})
		}
		m.conns[name] = conn
		if cfg.Default {
			if m.defaultName != "" {
				if log != nil {
					log.Error("站点存在多个默认数据库连接，仅使用先到配置", "site", siteID, "first", m.defaultName, "second", name)
				}
			} else {
				m.defaultName = name
			}
		}
	}
	if len(m.conns) == 0 {
		return nil
	}
	return m
}

func dbErrorSummary(err error) string {
	if err == nil {
		return "unknown"
	}
	msg := err.Error()
	switch {
	case strings.Contains(msg, "DSN 环境变量") || strings.Contains(msg, "未设置"):
		return "dsn_env_missing"
	case strings.Contains(msg, "打开数据库失败") || strings.Contains(msg, "不支持的数据库驱动") || strings.Contains(msg, "获取数据库连接池失败"):
		return "open_failed"
	case strings.Contains(msg, "数据库已关闭"):
		return "closed"
	default:
		return "read_failed"
	}
}

func (m *runtimeDatabases) names() []string {
	if m == nil {
		return nil
	}
	out := make([]string, len(m.namesList))
	copy(out, m.namesList)
	return out
}

func (m *runtimeDatabases) connection(name string) (*dbConnection, bool) {
	if m == nil {
		return nil, false
	}
	c, ok := m.conns[name]
	return c, ok
}

func (m *runtimeDatabases) defaultConnection() (*dbConnection, bool) {
	if m == nil || m.defaultName == "" {
		return nil, false
	}
	return m.connection(m.defaultName)
}

func (m *runtimeDatabases) close() {
	if m == nil || m.closed.Swap(true) {
		return
	}
	for _, c := range m.conns {
		c.close()
	}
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

func (c *dbConnection) openPool(p *dbPool) (*gorm.DB, error) {
	if c.closed.Load() {
		return nil, errors.New("数据库已关闭")
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if c.closed.Load() {
		return nil, errors.New("数据库已关闭")
	}
	if p.db != nil {
		return p.db, nil
	}
	dsn := strings.TrimSpace(os.Getenv(p.envName))
	if dsn == "" {
		return nil, fmt.Errorf("数据库 DSN 环境变量 %s 未设置", p.envName)
	}
	dialector, err := newDBDialector(c.cfg.Driver, dsn)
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
	sqlDB.SetMaxOpenConns(c.cfg.MaxOpenConns)
	sqlDB.SetMaxIdleConns(c.cfg.MaxIdleConns)
	sqlDB.SetConnMaxLifetime(parseDBDuration(c.cfg.ConnMaxLifetime, 30*time.Minute))
	sqlDB.SetConnMaxIdleTime(parseDBDuration(c.cfg.ConnMaxIdleTime, 5*time.Minute))
	p.db = gdb
	return gdb, nil
}

func parseDBDuration(raw string, def time.Duration) time.Duration {
	d, err := time.ParseDuration(strings.TrimSpace(raw))
	if err != nil || d < 0 {
		return def
	}
	return d
}

func (c *dbConnection) closePool(p *dbPool) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.db != nil {
		if sqlDB, err := p.db.DB(); err == nil && sqlDB != nil {
			_ = sqlDB.Close()
		}
		p.db = nil
	}
}

func (c *dbConnection) close() {
	if c.closed.Swap(true) {
		return
	}
	c.closePool(c.writePool)
	for _, p := range c.readPools {
		c.closePool(p)
	}
}

func (c *dbConnection) writeContext(ctx context.Context) (*gorm.DB, error) {
	gdb, err := c.openPool(c.writePool)
	if err != nil {
		return nil, err
	}
	return gdb.WithContext(ctx), nil
}

func (c *dbConnection) readContext(ctx context.Context, p *dbPool) (*gorm.DB, error) {
	gdb, err := c.openPool(p)
	if err != nil {
		return nil, err
	}
	return gdb.WithContext(ctx), nil
}

func (c *dbConnection) runWrite(ctx context.Context, fn func(*gorm.DB) (any, error)) (any, error) {
	base, err := c.writeContext(ctx)
	if err != nil {
		return nil, err
	}
	return fn(base)
}

func (c *dbConnection) runRead(ctx context.Context, fn func(*gorm.DB) (any, error)) (any, error) {
	if len(c.readPools) == 0 {
		return c.runWrite(ctx, fn)
	}
	n := len(c.readPools)
	start := int((c.nextRead.Add(1) - 1) % uint64(n))
	var lastErr error
	for i := 0; i < n; i++ {
		if err := ctx.Err(); err != nil {
			if lastErr != nil {
				return nil, lastErr
			}
			return nil, err
		}
		p := c.readPools[(start+i)%n]
		base, err := c.readContext(ctx, p)
		if err != nil {
			lastErr = err
			continue
		}
		res, err := fn(base)
		if err == nil {
			return res, nil
		}
		lastErr = err
	}
	if err := ctx.Err(); err != nil {
		if lastErr != nil {
			return nil, lastErr
		}
		return nil, err
	}
	if lastErr == nil {
		lastErr = errors.New("只读连接均不可用")
	}
	if c.log != nil {
		c.log.Warn("只读数据库连接失败，回退主库", "site", c.siteID, "connection", c.name, "err", dbErrorSummary(lastErr))
	}
	return c.runWrite(ctx, fn)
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

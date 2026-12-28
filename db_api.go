package main

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"math"
	"regexp"
	"strings"

	"github.com/dop251/goja"
	"gorm.io/gorm"
)

var (
	dbIdentifierRe = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)?$`)
	dbColumnRe     = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*$`)
)

type dbRoute int

const (
	dbRouteAuto dbRoute = iota
	dbRouteRead
	dbRouteWrite
)

func (inst *runtimeInstance) installRuntimeDB() error {
	if inst.db == nil {
		return nil
	}
	appVal := inst.vm.Get("app")
	appObj, ok := appVal.(*goja.Object)
	if !ok || appObj == nil {
		return errors.New("app 对象未初始化")
	}
	connsObj := inst.vm.NewObject()
	connObjs := make(map[string]*goja.Object)
	for _, name := range inst.db.names() {
		conn, ok := inst.db.connection(name)
		if !ok {
			continue
		}
		obj := inst.newDBConnectionObject(name, conn)
		connObjs[name] = obj
		if err := connsObj.Set(name, obj); err != nil {
			return err
		}
	}
	var defaultObj *goja.Object
	if def, ok := inst.db.defaultConnection(); ok {
		defaultObj = connObjs[def.name]
	}
	dbVal, err := inst.newCallableDBApp(defaultObj, connsObj)
	if err != nil {
		return err
	}
	return appObj.Set("db", dbVal)
}

func (inst *runtimeInstance) newCallableDBApp(defaultConn *goja.Object, connsObj *goja.Object) (goja.Value, error) {
	factoryVal, err := inst.vm.RunString(`(function (defaultConn, conns) {
  function requireDefault() {
    if (!defaultConn) {
      throw new Error("未配置默认数据库连接，请使用 app.db(\"名称\") 或 app.db.<名称> 访问");
    }
    return defaultConn;
  }
  function db(name) {
    if (arguments.length === 0 || name === undefined || name === null) {
      return requireDefault();
    }
    var key = String(name);
    if (!Object.prototype.hasOwnProperty.call(conns, key)) {
      throw new Error("数据库连接不存在: " + key);
    }
    return conns[key];
  }
  ["table", "raw", "exec", "transaction"].forEach(function (method) {
    db[method] = function () {
      var target = requireDefault();
      return target[method].apply(target, arguments);
    };
  });
  Object.defineProperty(db, "read", {
    enumerable: true,
    get: function () { return requireDefault().read; }
  });
  Object.defineProperty(db, "write", {
    enumerable: true,
    get: function () { return requireDefault().write; }
  });
  Object.keys(conns).forEach(function (name) {
    Object.defineProperty(db, name, {
      enumerable: true,
      get: function () { return conns[name]; }
    });
  });
  return db;
})`)
	if err != nil {
		return nil, err
	}
	factory, ok := goja.AssertFunction(factoryVal)
	if !ok {
		return nil, errors.New("初始化 app.db 失败")
	}
	var defaultVal goja.Value = goja.Null()
	if defaultConn != nil {
		defaultVal = defaultConn
	}
	return factory(goja.Undefined(), defaultVal, connsObj)
}

func (inst *runtimeInstance) requireCurrentOperation() *runtimeOperation {
	if inst.loading || inst.currentOp == nil {
		panic(inst.vm.NewGoError(errors.New("数据库操作只能在请求处理器或定时任务中调用")))
	}
	if inst.currentOp.isDone() {
		panic(inst.vm.NewGoError(errors.New("操作已结束，不能执行数据库操作")))
	}
	return inst.currentOp
}

func exportJSValue(v goja.Value) (out any, err error) {
	defer func() {
		if rec := recover(); rec != nil {
			out = nil
			err = runtimePanicError(rec)
		}
	}()
	if isNilRuntimeJSValue(v) {
		return nil, nil
	}
	return v.Export(), nil
}

func dbExportString(v goja.Value, name string) (string, error) {
	exported, err := exportJSValue(v)
	if err != nil {
		return "", err
	}
	s, ok := exported.(string)
	if !ok {
		return "", fmt.Errorf("%s 必须是字符串", name)
	}
	return s, nil
}

func dbExportArgs(call goja.FunctionCall, start int) ([]any, error) {
	args := make([]any, 0, len(call.Arguments)-start)
	for i := start; i < len(call.Arguments); i++ {
		v, err := exportJSValue(call.Argument(i))
		if err != nil {
			return nil, err
		}
		args = append(args, v)
	}
	return args, nil
}

func dbExportObject(v goja.Value, name string) (map[string]any, error) {
	exported, err := exportJSValue(v)
	if err != nil {
		return nil, err
	}
	m, ok := exported.(map[string]any)
	if !ok || m == nil {
		return nil, fmt.Errorf("%s 必须是对象", name)
	}
	return m, nil
}

func dbExportRecords(v goja.Value) ([]map[string]any, error) {
	exported, err := exportJSValue(v)
	if err != nil {
		return nil, err
	}
	switch x := exported.(type) {
	case map[string]any:
		if len(x) == 0 {
			return nil, errors.New("create 记录不能为空对象")
		}
		return []map[string]any{x}, nil
	case []any:
		if len(x) == 0 {
			return nil, errors.New("create 记录不能为空数组")
		}
		out := make([]map[string]any, 0, len(x))
		for _, item := range x {
			m, ok := item.(map[string]any)
			if !ok || len(m) == 0 {
				return nil, errors.New("create 记录必须是非空对象数组")
			}
			out = append(out, m)
		}
		return out, nil
	case []map[string]any:
		if len(x) == 0 {
			return nil, errors.New("create 记录不能为空数组")
		}
		for _, m := range x {
			if len(m) == 0 {
				return nil, errors.New("create 记录不能为空对象")
			}
		}
		return x, nil
	default:
		return nil, errors.New("create 需要一个对象或非空对象数组")
	}
}

func dbNonNegativeInt(call goja.FunctionCall, idx int, name string) (int, error) {
	if idx >= len(call.Arguments) || isNilRuntimeJSValue(call.Argument(idx)) {
		return 0, fmt.Errorf("%s 必须是非负整数", name)
	}
	exported, err := exportJSValue(call.Argument(idx))
	if err != nil {
		return 0, err
	}
	var n float64
	switch x := exported.(type) {
	case int64:
		n = float64(x)
	case float64:
		n = x
	default:
		return 0, fmt.Errorf("%s 必须是非负整数", name)
	}
	if math.IsNaN(n) || math.IsInf(n, 0) || n < 0 || math.Trunc(n) != n || n > math.MaxInt32 {
		return 0, fmt.Errorf("%s 必须是非负整数", name)
	}
	return int(n), nil
}

func (inst *runtimeInstance) newDBConnectionObject(name string, conn *dbConnection) *goja.Object {
	obj := inst.newDBEndpointObject(name, dbRouteAuto, nil, true)
	readObj := inst.newDBEndpointObject(name, dbRouteRead, nil, false)
	writeObj := inst.newDBEndpointObject(name, dbRouteWrite, nil, true)
	_ = obj.Set("read", readObj)
	_ = obj.Set("write", writeObj)
	return obj
}

func (inst *runtimeInstance) newDBEndpointObject(connName string, route dbRoute, tx *gorm.DB, allowTransaction bool) *goja.Object {
	obj := inst.vm.NewObject()
	_ = obj.Set("table", func(call goja.FunctionCall) goja.Value {
		if len(call.Arguments) < 1 {
			panic(inst.vm.NewGoError(errors.New("table 需要表名")))
		}
		name, err := dbExportString(call.Argument(0), "table")
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		name = strings.TrimSpace(name)
		if !dbIdentifierRe.MatchString(name) {
			panic(inst.vm.NewGoError(fmt.Errorf("表名 %q 无效", name)))
		}
		return inst.newDBQueryBuilder(dbChain{table: name}, tx, connName, route)
	})
	_ = obj.Set("raw", func(call goja.FunctionCall) goja.Value {
		op := inst.requireCurrentOperation()
		if len(call.Arguments) < 1 {
			return inst.rejectedDBPromise(errors.New("raw 需要 SQL 字符串"))
		}
		sqlText, err := dbExportString(call.Argument(0), "sql")
		if err != nil || strings.TrimSpace(sqlText) == "" {
			if err == nil {
				err = errors.New("raw 需要非空 SQL 字符串")
			}
			return inst.rejectedDBPromise(err)
		}
		args, err := dbExportArgs(call, 1)
		if err != nil {
			return inst.rejectedDBPromise(err)
		}
		return inst.startDBPromise(op, func(ctx context.Context) (any, error) {
			return inst.dbRunEndpoint(ctx, tx, connName, route, true, func(base *gorm.DB) (any, error) {
				return dbRaw(base, sqlText, args)
			})
		})
	})
	if route != dbRouteRead {
		_ = obj.Set("exec", func(call goja.FunctionCall) goja.Value {
			op := inst.requireCurrentOperation()
			if len(call.Arguments) < 1 {
				return inst.rejectedDBPromise(errors.New("exec 需要 SQL 字符串"))
			}
			sqlText, err := dbExportString(call.Argument(0), "sql")
			if err != nil || strings.TrimSpace(sqlText) == "" {
				if err == nil {
					err = errors.New("exec 需要非空 SQL 字符串")
				}
				return inst.rejectedDBPromise(err)
			}
			args, err := dbExportArgs(call, 1)
			if err != nil {
				return inst.rejectedDBPromise(err)
			}
			return inst.startDBPromise(op, func(ctx context.Context) (any, error) {
				return inst.dbRunEndpoint(ctx, tx, connName, route, false, func(base *gorm.DB) (any, error) {
					return dbExec(base, sqlText, args)
				})
			})
		})
	}
	if allowTransaction && route != dbRouteRead {
		_ = obj.Set("transaction", func(call goja.FunctionCall) goja.Value {
			op := inst.requireCurrentOperation()
			if len(call.Arguments) < 1 {
				return inst.rejectedDBPromise(errors.New("transaction 需要回调函数"))
			}
			callback, ok := goja.AssertFunction(call.Argument(0))
			if !ok {
				return inst.rejectedDBPromise(errors.New("transaction 回调必须是函数"))
			}
			if !op.inTx.CompareAndSwap(false, true) {
				return inst.rejectedDBPromise(errors.New("不支持嵌套事务"))
			}
			return inst.startTransactionPromise(op, connName, callback)
		})
	}
	return obj
}

func (inst *runtimeInstance) startTransactionPromise(op *runtimeOperation, connName string, callback goja.Callable) goja.Value {
	promise, resolve, reject := inst.vm.NewPromise()
	go func() {
		base, err := inst.dbWriteBase(op.ctx, connName)
		if err != nil {
			inst.finishTransactionStartError(op, reject, err)
			return
		}
		tx := base.Begin()
		if tx.Error != nil {
			inst.finishTransactionStartError(op, reject, tx.Error)
			return
		}
		if op.isDone() {
			go func() {
				_ = tx.Rollback().Error
				op.inTx.Store(false)
			}()
			return
		}
		if !inst.postRuntimeJob(op.ctx, func() {
			inst.runTransactionCallback(op, tx, connName, callback, resolve, reject)
		}) {
			go func() {
				_ = tx.Rollback().Error
				op.inTx.Store(false)
			}()
		}
	}()
	return inst.vm.ToValue(promise)
}

func (inst *runtimeInstance) finishTransactionStartError(op *runtimeOperation, reject func(interface{}) error, err error) {
	op.inTx.Store(false)
	if op.isDone() {
		return
	}
	inst.postRuntimeJob(op.ctx, func() {
		if op.isDone() {
			return
		}
		_, runErr := inst.runOperationJS(op, func() (goja.Value, error) {
			if rerr := reject(inst.vm.NewGoError(err)); rerr != nil {
				return nil, rerr
			}
			return nil, nil
		})
		if runErr != nil && !op.isDone() {
			op.complete(runtimeHandlerResult{err: runtimeNormalizeError(runErr)})
		}
	})
}

func (inst *runtimeInstance) runTransactionCallback(op *runtimeOperation, tx *gorm.DB, connName string, callback goja.Callable, resolve, reject func(interface{}) error) {
	if op.isDone() {
		go func() {
			_ = tx.Rollback().Error
			op.inTx.Store(false)
		}()
		return
	}
	txObj := inst.newDBEndpointObject(connName, dbRouteWrite, tx, false)
	_, err := inst.runOperationJS(op, func() (goja.Value, error) {
		value, err := callback(goja.Undefined(), txObj)
		if err != nil {
			inst.rollbackTransaction(op, tx, reject, runtimeNormalizeError(err))
			return nil, nil
		}
		if runtimeIsPromise(value) {
			inst.attachTransactionPromise(op, tx, value, resolve, reject)
			return nil, nil
		}
		inst.commitTransaction(op, tx, value, resolve, reject)
		return nil, nil
	})
	if err != nil && !op.isDone() {
		err = runtimeNormalizeError(err)
		if errors.Is(err, errRuntimeTimeout) {
			op.complete(runtimeHandlerResult{err: err})
			go func() {
				_ = tx.Rollback().Error
				op.inTx.Store(false)
			}()
			return
		}
		inst.rollbackTransaction(op, tx, reject, err)
	}
}

func (inst *runtimeInstance) attachTransactionPromise(op *runtimeOperation, tx *gorm.DB, value goja.Value, resolve, reject func(interface{}) error) {
	rollbackDone := func() {
		go func() {
			_ = tx.Rollback().Error
			op.inTx.Store(false)
		}()
	}
	onFulfilled := inst.vm.ToValue(func(call goja.FunctionCall) (ret goja.Value) {
		ret = goja.Undefined()
		defer func() {
			if rec := recover(); rec != nil {
				if op.isDone() {
					rollbackDone()
				} else {
					inst.rollbackTransaction(op, tx, reject, runtimePanicError(rec))
				}
			}
		}()
		if op.isDone() {
			rollbackDone()
			return
		}
		inst.commitTransaction(op, tx, call.Argument(0), resolve, reject)
		return
	})
	onRejected := inst.vm.ToValue(func(call goja.FunctionCall) (ret goja.Value) {
		ret = goja.Undefined()
		defer func() {
			if rec := recover(); rec != nil {
				if op.isDone() {
					rollbackDone()
				} else {
					inst.rollbackTransaction(op, tx, reject, runtimePanicError(rec))
				}
			}
		}()
		if op.isDone() {
			rollbackDone()
			return
		}
		inst.rollbackTransaction(op, tx, reject, runtimeRejectionError(call.Argument(0)))
		return
	})
	if _, err := inst.awaitPromise(goja.Undefined(), value, onFulfilled, onRejected); err != nil && !op.isDone() {
		inst.rollbackTransaction(op, tx, reject, runtimeNormalizeError(err))
	}
}

func (inst *runtimeInstance) commitTransaction(op *runtimeOperation, tx *gorm.DB, value goja.Value, resolve, reject func(interface{}) error) {
	go func() {
		if op.isDone() {
			_ = tx.Rollback().Error
			op.inTx.Store(false)
			return
		}
		commitErr := tx.Commit().Error
		op.inTx.Store(false)
		if op.isDone() {
			return
		}
		inst.postRuntimeJob(op.ctx, func() {
			if op.isDone() {
				return
			}
			_, runErr := inst.runOperationJS(op, func() (goja.Value, error) {
				if commitErr != nil {
					if rerr := reject(inst.vm.NewGoError(commitErr)); rerr != nil {
						return nil, rerr
					}
					return nil, nil
				}
				if rerr := resolve(value); rerr != nil {
					return nil, rerr
				}
				return nil, nil
			})
			if runErr != nil && !op.isDone() {
				op.complete(runtimeHandlerResult{err: runtimeNormalizeError(runErr)})
			}
		})
	}()
}

func (inst *runtimeInstance) rollbackTransaction(op *runtimeOperation, tx *gorm.DB, reject func(interface{}) error, cause error) {
	go func() {
		if rollErr := tx.Rollback().Error; rollErr != nil && !errors.Is(rollErr, sql.ErrTxDone) {
			inst.log.Error("回滚数据库事务失败", "site", inst.siteID, "err", rollErr)
		}
		op.inTx.Store(false)
		if op.isDone() {
			return
		}
		inst.postRuntimeJob(op.ctx, func() {
			if op.isDone() {
				return
			}
			_, runErr := inst.runOperationJS(op, func() (goja.Value, error) {
				if rerr := reject(inst.vm.NewGoError(cause)); rerr != nil {
					return nil, rerr
				}
				return nil, nil
			})
			if runErr != nil && !op.isDone() {
				op.complete(runtimeHandlerResult{err: runtimeNormalizeError(runErr)})
			}
		})
	}()
}

func (inst *runtimeInstance) newDBQueryBuilder(chain dbChain, tx *gorm.DB, connName string, route dbRoute) *goja.Object {
	obj := inst.vm.NewObject()
	_ = obj.Set("where", func(call goja.FunctionCall) goja.Value {
		if len(call.Arguments) < 1 {
			panic(inst.vm.NewGoError(errors.New("where 需要条件")))
		}
		exported, err := exportJSValue(call.Argument(0))
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		nc := chain.clone()
		if cond, ok := exported.(map[string]any); ok {
			if len(call.Arguments) > 1 {
				panic(inst.vm.NewGoError(errors.New("where 对象条件不接受额外参数")))
			}
			for key := range cond {
				if !dbColumnRe.MatchString(key) {
					panic(inst.vm.NewGoError(fmt.Errorf("where 字段名 %q 无效", key)))
				}
			}
			if len(cond) > 0 {
				nc.wheres = append(nc.wheres, dbWhere{cond: cond})
			}
			return inst.newDBQueryBuilder(nc, tx, connName, route)
		}
		query, ok := exported.(string)
		if !ok {
			panic(inst.vm.NewGoError(errors.New("where 需要字符串或对象条件")))
		}
		query = strings.TrimSpace(query)
		if query == "" {
			panic(inst.vm.NewGoError(errors.New("where 条件不能为空")))
		}
		args, err := dbExportArgs(call, 1)
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		nc.wheres = append(nc.wheres, dbWhere{clause: query, args: args})
		return inst.newDBQueryBuilder(nc, tx, connName, route)
	})
	_ = obj.Set("select", func(call goja.FunctionCall) goja.Value {
		if len(call.Arguments) < 1 {
			panic(inst.vm.NewGoError(errors.New("select 需要列名")))
		}
		cols := make([]string, 0, len(call.Arguments))
		for i := range call.Arguments {
			s, err := dbExportString(call.Argument(i), "select")
			if err != nil {
				panic(inst.vm.NewGoError(err))
			}
			s = strings.TrimSpace(s)
			if s == "" {
				panic(inst.vm.NewGoError(errors.New("select 列名不能为空")))
			}
			cols = append(cols, s)
		}
		nc := chain.clone()
		nc.selects = append(nc.selects, cols...)
		return inst.newDBQueryBuilder(nc, tx, connName, route)
	})
	_ = obj.Set("order", func(call goja.FunctionCall) goja.Value {
		if len(call.Arguments) < 1 {
			panic(inst.vm.NewGoError(errors.New("order 需要排序表达式")))
		}
		expr, err := dbExportString(call.Argument(0), "order")
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		expr = strings.TrimSpace(expr)
		if expr == "" {
			panic(inst.vm.NewGoError(errors.New("order 表达式不能为空")))
		}
		nc := chain.clone()
		nc.orders = append(nc.orders, expr)
		return inst.newDBQueryBuilder(nc, tx, connName, route)
	})
	_ = obj.Set("limit", func(call goja.FunctionCall) goja.Value {
		n, err := dbNonNegativeInt(call, 0, "limit")
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		nc := chain.clone()
		v := n
		nc.limit = &v
		return inst.newDBQueryBuilder(nc, tx, connName, route)
	})
	_ = obj.Set("offset", func(call goja.FunctionCall) goja.Value {
		n, err := dbNonNegativeInt(call, 0, "offset")
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		nc := chain.clone()
		v := n
		nc.offset = &v
		return inst.newDBQueryBuilder(nc, tx, connName, route)
	})
	readTerminal := func(fn func(*gorm.DB, dbChain) (any, error)) func(goja.FunctionCall) goja.Value {
		return func(call goja.FunctionCall) goja.Value {
			op := inst.requireCurrentOperation()
			return inst.startDBPromise(op, func(ctx context.Context) (any, error) {
				return inst.dbRunEndpoint(ctx, tx, connName, route, true, func(base *gorm.DB) (any, error) {
					return fn(base, chain)
				})
			})
		}
	}
	_ = obj.Set("find", readTerminal(func(base *gorm.DB, ch dbChain) (any, error) { return dbFind(base, ch) }))
	_ = obj.Set("first", readTerminal(func(base *gorm.DB, ch dbChain) (any, error) { return dbFirst(base, ch) }))
	_ = obj.Set("count", readTerminal(func(base *gorm.DB, ch dbChain) (any, error) { return dbCount(base, ch) }))
	_ = obj.Set("pluck", func(call goja.FunctionCall) goja.Value {
		op := inst.requireCurrentOperation()
		if len(call.Arguments) < 1 {
			return inst.rejectedDBPromise(errors.New("pluck 需要列名"))
		}
		column, err := dbExportString(call.Argument(0), "column")
		if err != nil {
			return inst.rejectedDBPromise(err)
		}
		column = strings.TrimSpace(column)
		if !dbIdentifierRe.MatchString(column) {
			return inst.rejectedDBPromise(fmt.Errorf("列名 %q 无效", column))
		}
		return inst.startDBPromise(op, func(ctx context.Context) (any, error) {
			return inst.dbRunEndpoint(ctx, tx, connName, route, true, func(base *gorm.DB) (any, error) {
				return dbPluck(base, chain, column)
			})
		})
	})
	_ = obj.Set("create", func(call goja.FunctionCall) goja.Value {
		op := inst.requireCurrentOperation()
		if tx == nil && route == dbRouteRead {
			return inst.rejectedDBPromise(errors.New("只读连接不支持写操作"))
		}
		if len(call.Arguments) < 1 {
			return inst.rejectedDBPromise(errors.New("create 需要对象或对象数组"))
		}
		records, err := dbExportRecords(call.Argument(0))
		if err != nil {
			return inst.rejectedDBPromise(err)
		}
		return inst.startDBPromise(op, func(ctx context.Context) (any, error) {
			return inst.dbRunEndpoint(ctx, tx, connName, route, false, func(base *gorm.DB) (any, error) {
				return dbCreate(base, chain, records)
			})
		})
	})
	_ = obj.Set("update", func(call goja.FunctionCall) goja.Value {
		op := inst.requireCurrentOperation()
		if tx == nil && route == dbRouteRead {
			return inst.rejectedDBPromise(errors.New("只读连接不支持写操作"))
		}
		if len(call.Arguments) < 1 {
			return inst.rejectedDBPromise(errors.New("update 需要对象"))
		}
		values, err := dbExportObject(call.Argument(0), "update")
		if err != nil {
			return inst.rejectedDBPromise(err)
		}
		if len(values) == 0 {
			return inst.rejectedDBPromise(errors.New("update 内容不能为空"))
		}
		return inst.startDBPromise(op, func(ctx context.Context) (any, error) {
			return inst.dbRunEndpoint(ctx, tx, connName, route, false, func(base *gorm.DB) (any, error) {
				return dbUpdate(base, chain, values)
			})
		})
	})
	_ = obj.Set("delete", func(call goja.FunctionCall) goja.Value {
		op := inst.requireCurrentOperation()
		if tx == nil && route == dbRouteRead {
			return inst.rejectedDBPromise(errors.New("只读连接不支持写操作"))
		}
		return inst.startDBPromise(op, func(ctx context.Context) (any, error) {
			return inst.dbRunEndpoint(ctx, tx, connName, route, false, func(base *gorm.DB) (any, error) {
				return dbDelete(base, chain)
			})
		})
	})
	return obj
}

func (inst *runtimeInstance) dbRunEndpoint(ctx context.Context, tx *gorm.DB, connName string, route dbRoute, readOp bool, fn func(*gorm.DB) (any, error)) (any, error) {
	if tx != nil {
		return fn(tx.WithContext(ctx))
	}
	if inst.db == nil {
		return nil, errors.New("站点未配置数据库")
	}
	conn, ok := inst.db.connection(connName)
	if !ok {
		return nil, fmt.Errorf("数据库连接不存在: %s", connName)
	}
	useRead := false
	switch route {
	case dbRouteWrite:
		useRead = false
	case dbRouteRead:
		useRead = true
	default:
		useRead = readOp
	}
	if useRead {
		return conn.runRead(ctx, fn)
	}
	return conn.runWrite(ctx, fn)
}

func (inst *runtimeInstance) dbWriteBase(ctx context.Context, connName string) (*gorm.DB, error) {
	if inst.db == nil {
		return nil, errors.New("站点未配置数据库")
	}
	conn, ok := inst.db.connection(connName)
	if !ok {
		return nil, fmt.Errorf("数据库连接不存在: %s", connName)
	}
	return conn.writeContext(ctx)
}

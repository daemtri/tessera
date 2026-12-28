package main

import (
	"context"
	"errors"
	"fmt"
	"reflect"
	"sync"
	"sync/atomic"
	"time"

	"github.com/dop251/goja"
)

var errRuntimeStopped = errors.New("runtime stopped")

// runtimeAsyncContextTracker propagates the owning request/timer operation through
// Promise reactions and async/await continuations using goja's async context API.
type runtimeAsyncContextTracker struct {
	inst  *runtimeInstance
	saved []*runtimeOperation
}

func (t *runtimeAsyncContextTracker) Grab() interface{} {
	if t.inst.currentOp == nil {
		return nil
	}
	return t.inst.currentOp
}

func (t *runtimeAsyncContextTracker) Resumed(trackingObject interface{}) {
	t.saved = append(t.saved, t.inst.currentOp)
	if op, ok := trackingObject.(*runtimeOperation); ok {
		t.inst.currentOp = op
	} else {
		t.inst.currentOp = nil
	}
}

func (t *runtimeAsyncContextTracker) Exited() {
	if len(t.saved) == 0 {
		t.inst.currentOp = nil
		return
	}
	last := len(t.saved) - 1
	t.inst.currentOp = t.saved[last]
	t.saved = t.saved[:last]
}

type runtimeOperation struct {
	inst     *runtimeInstance
	ctx      context.Context
	cancel   context.CancelFunc
	deadline time.Time
	phase    string
	detail   string
	inTx     atomic.Bool
	done     atomic.Bool
	once     sync.Once
	onDone   func(runtimeHandlerResult)
}

func newRuntimeOperation(inst *runtimeInstance, timeout time.Duration, phase, detail string, onDone func(runtimeHandlerResult)) *runtimeOperation {
	deadline := time.Now().Add(timeout)
	ctx, cancel := context.WithDeadline(context.Background(), deadline)
	op := &runtimeOperation{
		inst:     inst,
		ctx:      ctx,
		cancel:   cancel,
		deadline: deadline,
		phase:    phase,
		detail:   detail,
		onDone:   onDone,
	}
	inst.registerOperation(op)
	// context.AfterFunc fires only when the context is not canceled by complete;
	// complete cancels the context, so normal completion does not leave a timer goroutine.
	context.AfterFunc(ctx, func() {
		if errors.Is(ctx.Err(), context.DeadlineExceeded) {
			op.complete(runtimeHandlerResult{err: errRuntimeTimeout})
		}
	})
	return op
}

func (op *runtimeOperation) isDone() bool {
	return op.done.Load()
}

func (op *runtimeOperation) complete(res runtimeHandlerResult) {
	op.once.Do(func() {
		op.done.Store(true)
		op.cancel()
		op.inst.unregisterOperation(op)
		if op.onDone != nil {
			op.onDone(res)
		}
	})
}

func (inst *runtimeInstance) registerOperation(op *runtimeOperation) {
	inst.opsMu.Lock()
	if inst.ops == nil {
		inst.ops = make(map[*runtimeOperation]struct{})
	}
	inst.ops[op] = struct{}{}
	inst.opsMu.Unlock()
}

func (inst *runtimeInstance) unregisterOperation(op *runtimeOperation) {
	inst.opsMu.Lock()
	delete(inst.ops, op)
	inst.opsMu.Unlock()
}

func (inst *runtimeInstance) cancelOperations(err error) {
	inst.opsMu.Lock()
	ops := make([]*runtimeOperation, 0, len(inst.ops))
	for op := range inst.ops {
		ops = append(ops, op)
	}
	inst.opsMu.Unlock()
	for _, op := range ops {
		op.complete(runtimeHandlerResult{err: err})
	}
}

func (inst *runtimeInstance) installRuntimeAwaitHelper() error {
	value, err := inst.vm.RunString(`(function (value, onFulfilled, onRejected) {
  Promise.resolve(value).then(onFulfilled, onRejected);
})`)
	if err != nil {
		return err
	}
	fn, ok := goja.AssertFunction(value)
	if !ok {
		return errors.New("初始化 Promise 等待助手失败")
	}
	inst.awaitPromise = fn
	return nil
}

func runtimeIsPromise(v goja.Value) bool {
	obj, ok := v.(*goja.Object)
	if !ok || obj == nil {
		return false
	}
	return obj.ExportType() == reflect.TypeOf((*goja.Promise)(nil))
}

func runtimeRejectionError(v goja.Value) (err error) {
	defer func() {
		if rec := recover(); rec != nil {
			err = errors.New("Promise rejected")
		}
	}()
	if v == nil || goja.IsUndefined(v) || goja.IsNull(v) {
		return errors.New("Promise rejected")
	}
	return errors.New(v.String())
}

func runtimePanicError(rec any) error {
	if err, ok := rec.(error); ok {
		return err
	}
	return fmt.Errorf("%v", rec)
}

func runtimeNormalizeError(err error) error {
	if err == nil {
		return nil
	}
	if errors.Is(err, errRuntimeTimeout) || errors.Is(err, errRuntimeStopped) {
		return err
	}
	var ie *goja.InterruptedError
	if errors.As(err, &ie) {
		return errRuntimeTimeout
	}
	return err
}

func (inst *runtimeInstance) safeResponseFromValue(value goja.Value) (resp *runtimeResponse, err error) {
	defer func() {
		if rec := recover(); rec != nil {
			resp = nil
			err = runtimePanicError(rec)
		}
	}()
	return inst.responseFromValue(value)
}

func (inst *runtimeInstance) runOperationJS(op *runtimeOperation, fn func() (goja.Value, error)) (goja.Value, error) {
	if op.isDone() {
		if errors.Is(op.ctx.Err(), context.DeadlineExceeded) {
			return nil, errRuntimeTimeout
		}
		return nil, errRuntimeStopped
	}
	remaining := time.Until(op.deadline)
	if remaining <= 0 {
		return nil, errRuntimeTimeout
	}
	prevOp := inst.currentOp
	prevPhase, prevDetail := inst.phase, inst.detail
	inst.currentOp = op
	inst.setPhase(op.phase, op.detail)
	defer func() {
		inst.currentOp = prevOp
		inst.setPhase(prevPhase, prevDetail)
	}()
	return inst.runJSWithTimeout(remaining, fn)
}

func (inst *runtimeInstance) executeHandlerOperation(handler goja.Callable, rc runtimeRequestContext) runtimeHandlerResult {
	resultCh := make(chan runtimeHandlerResult, 1)
	op := newRuntimeOperation(inst, inst.timeout, "request", rc.path, func(res runtimeHandlerResult) {
		resultCh <- res
	})
	if !inst.call(func() {
		inst.startHandlerOperation(op, handler, rc)
	}) {
		op.complete(runtimeHandlerResult{err: errRuntimeStopped})
		return <-resultCh
	}
	return <-resultCh
}

func (inst *runtimeInstance) startHandlerOperation(op *runtimeOperation, handler goja.Callable, rc runtimeRequestContext) {
	if op.isDone() {
		return
	}
	_, err := inst.runOperationJS(op, func() (goja.Value, error) {
		ctxObj, err := inst.buildContext(rc)
		if err != nil {
			op.complete(runtimeHandlerResult{err: err})
			return nil, nil
		}
		value, err := handler(goja.Undefined(), ctxObj)
		if err != nil {
			op.complete(runtimeHandlerResult{err: runtimeNormalizeError(err)})
			return nil, nil
		}
		if runtimeIsPromise(value) {
			inst.attachHandlerPromise(op, value)
			return nil, nil
		}
		resp, err := inst.safeResponseFromValue(value)
		op.complete(runtimeHandlerResult{resp: resp, err: err})
		return nil, nil
	})
	if err != nil && !op.isDone() {
		op.complete(runtimeHandlerResult{err: runtimeNormalizeError(err)})
	}
}

func (inst *runtimeInstance) attachOperationPromise(op *runtimeOperation, value goja.Value, resolve func(goja.Value) runtimeHandlerResult) {
	onFulfilled := inst.vm.ToValue(func(call goja.FunctionCall) (ret goja.Value) {
		ret = goja.Undefined()
		defer func() {
			if rec := recover(); rec != nil && !op.isDone() {
				op.complete(runtimeHandlerResult{err: runtimePanicError(rec)})
			}
		}()
		if op.isDone() {
			return
		}
		op.complete(resolve(call.Argument(0)))
		return
	})
	onRejected := inst.vm.ToValue(func(call goja.FunctionCall) (ret goja.Value) {
		ret = goja.Undefined()
		defer func() {
			if rec := recover(); rec != nil && !op.isDone() {
				op.complete(runtimeHandlerResult{err: runtimePanicError(rec)})
			}
		}()
		if op.isDone() {
			return
		}
		op.complete(runtimeHandlerResult{err: runtimeRejectionError(call.Argument(0))})
		return
	})
	if _, err := inst.awaitPromise(goja.Undefined(), value, onFulfilled, onRejected); err != nil && !op.isDone() {
		op.complete(runtimeHandlerResult{err: err})
	}
}

func (inst *runtimeInstance) attachHandlerPromise(op *runtimeOperation, value goja.Value) {
	inst.attachOperationPromise(op, value, func(v goja.Value) runtimeHandlerResult {
		resp, err := inst.safeResponseFromValue(v)
		return runtimeHandlerResult{resp: resp, err: err}
	})
}

func (inst *runtimeInstance) rejectedDBPromise(err error) goja.Value {
	promise, _, reject := inst.vm.NewPromise()
	_ = reject(inst.vm.NewGoError(err))
	return inst.vm.ToValue(promise)
}

func (inst *runtimeInstance) startDBPromise(op *runtimeOperation, work func(context.Context) (any, error)) goja.Value {
	promise, resolve, reject := inst.vm.NewPromise()
	go func() {
		var result any
		var err error
		func() {
			defer func() {
				if rec := recover(); rec != nil {
					result = nil
					err = runtimePanicError(rec)
				}
			}()
			result, err = work(op.ctx)
		}()
		if op.isDone() {
			return
		}
		inst.postRuntimeJob(op.ctx, func() {
			if op.isDone() {
				return
			}
			_, runErr := inst.runOperationJS(op, func() (goja.Value, error) {
				if err != nil {
					if rerr := reject(inst.vm.NewGoError(err)); rerr != nil {
						return nil, rerr
					}
					return nil, nil
				}
				if rerr := resolve(inst.vm.ToValue(result)); rerr != nil {
					return nil, rerr
				}
				return nil, nil
			})
			if runErr != nil && !op.isDone() {
				op.complete(runtimeHandlerResult{err: runErr})
			}
		})
	}()
	return inst.vm.ToValue(promise)
}

// postRuntimeJob schedules fn on the event loop without waiting for it.
func (inst *runtimeInstance) postRuntimeJob(ctx context.Context, fn func()) bool {
	job := &runtimeJob{fn: fn, done: make(chan struct{})}
	if ctx == nil {
		select {
		case inst.jobs <- job:
			return true
		case <-inst.stopCh:
			return false
		}
	}
	select {
	case inst.jobs <- job:
		return true
	case <-inst.stopCh:
		return false
	case <-ctx.Done():
		return false
	}
}

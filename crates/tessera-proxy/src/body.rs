//! Request body limiting and streaming response bodies.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use http_body::{Body as HttpBody, Frame, SizeHint};
use http_body_util::BodyStream;
use hyper::body::Incoming;

use crate::balance::UpstreamGuard;
use crate::route::ProxyRoute;

#[derive(Debug)]
enum ProxyBodyError {
    TooLarge,
    Read,
}

impl fmt::Display for ProxyBodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("request body too large"),
            Self::Read => f.write_str("request body read failed"),
        }
    }
}

impl std::error::Error for ProxyBodyError {}

struct LimitedBody {
    inner: Body,
    remaining: u64,
    too_large: Arc<AtomicBool>,
}

impl HttpBody for LimitedBody {
    type Data = Bytes;
    type Error = ProxyBodyError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = &mut *self;
        if this.too_large.load(Ordering::Acquire) {
            return Poll::Ready(Some(Err(ProxyBodyError::TooLarge)));
        }
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    let len = data.len() as u64;
                    if len > this.remaining {
                        this.remaining = 0;
                        this.too_large.store(true, Ordering::Release);
                        return Poll::Ready(Some(Err(ProxyBodyError::TooLarge)));
                    }
                    this.remaining -= len;
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(_))) => Poll::Ready(Some(Err(ProxyBodyError::Read))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
}

#[derive(Clone)]
pub(crate) struct LimitState {
    too_large: Arc<AtomicBool>,
}

impl LimitState {
    pub(crate) fn exceeded(&self) -> bool {
        self.too_large.load(Ordering::Acquire)
    }
}

pub(crate) fn limit_body(body: Body, max_bytes: u64) -> (Body, LimitState) {
    let too_large = Arc::new(AtomicBool::new(false));
    let limited = LimitedBody {
        inner: body,
        remaining: max_bytes,
        too_large: too_large.clone(),
    };
    (
        Body::new(limited),
        LimitState { too_large },
    )
}

struct ResponseStreamState {
    stream: BodyStream<Incoming>,
    idle: Duration,
    _guard: UpstreamGuard,
    _route: Arc<ProxyRoute>,
    done: bool,
}

struct FlushState {
    stream: BodyStream<Incoming>,
    idle: Duration,
    interval: Duration,
    _guard: UpstreamGuard,
    _route: Arc<ProxyRoute>,
    buffer: BytesMut,
    flush_at: Option<tokio::time::Instant>,
    done: bool,
}

const FLUSH_BUFFER_BYTES: usize = 16 * 1024;

fn flush_error(message: &'static str, timed_out: bool) -> io::Error {
    if timed_out {
        io::Error::new(io::ErrorKind::TimedOut, message)
    } else {
        io::Error::other(message)
    }
}

fn take_buffer(state: &mut FlushState) -> Option<Bytes> {
    state.flush_at = None;
    if state.buffer.is_empty() {
        None
    } else {
        Some(state.buffer.split().freeze())
    }
}

pub(crate) fn stream_response(
    incoming: Incoming,
    idle: Duration,
    flush_interval_ms: i64,
    guard: UpstreamGuard,
    route: Arc<ProxyRoute>,
) -> Body {
    if flush_interval_ms > 0 {
        let state = FlushState {
            stream: BodyStream::new(incoming),
            idle,
            interval: Duration::from_millis(flush_interval_ms as u64),
            _guard: guard,
            _route: route,
            buffer: BytesMut::new(),
            flush_at: None,
            done: false,
        };
        let stream = futures_util::stream::unfold(state, |mut state| async move {
            if state.done {
                return None;
            }
            loop {
                if let Some(deadline) = state.flush_at {
                    tokio::select! {
                        biased;
                        _ = tokio::time::sleep_until(deadline) => {
                            if let Some(chunk) = take_buffer(&mut state) {
                                return Some((Ok::<Bytes, io::Error>(chunk), state));
                            }
                        }
                        next = tokio::time::timeout(state.idle, state.stream.next()) => {
                            match next {
                                Ok(Some(Ok(frame))) => {
                                    if let Some(data) = frame.data_ref() {
                                        state.buffer.extend_from_slice(data);
                                        if state.buffer.len() >= FLUSH_BUFFER_BYTES {
                                            if let Some(chunk) = take_buffer(&mut state) {
                                                return Some((Ok(chunk), state));
                                            }
                                        } else if state.flush_at.is_none() {
                                            state.flush_at = Some(
                                                tokio::time::Instant::now()
                                                    + state.interval.min(state.idle),
                                            );
                                        }
                                    }
                                }
                                Ok(Some(Err(_))) => {
                                    state.done = true;
                                    return Some((Err(flush_error("upstream response read failed", false)), state));
                                }
                                Ok(None) => {
                                    if let Some(chunk) = take_buffer(&mut state) {
                                        state.done = true;
                                        return Some((Ok(chunk), state));
                                    }
                                    return None;
                                }
                                Err(_) => {
                                    state.done = true;
                                    return Some((Err(flush_error("upstream response idle timeout", true)), state));
                                }
                            }
                        }
                    }
                } else {
                    match tokio::time::timeout(state.idle, state.stream.next()).await {
                        Ok(Some(Ok(frame))) => {
                            if let Some(data) = frame.data_ref() {
                                state.buffer.extend_from_slice(data);
                                if state.buffer.len() >= FLUSH_BUFFER_BYTES {
                                    if let Some(chunk) = take_buffer(&mut state) {
                                        return Some((Ok(chunk), state));
                                    }
                                } else {
                                    state.flush_at = Some(
                                        tokio::time::Instant::now()
                                            + state.interval.min(state.idle),
                                    );
                                }
                            }
                        }
                        Ok(Some(Err(_))) => {
                            state.done = true;
                            return Some((Err(flush_error("upstream response read failed", false)), state));
                        }
                        Ok(None) => return None,
                        Err(_) => {
                            state.done = true;
                            return Some((Err(flush_error("upstream response idle timeout", true)), state));
                        }
                    }
                }
            }
        });
        return Body::from_stream(stream.fuse());
    }

    let state = ResponseStreamState {
        stream: BodyStream::new(incoming),
        idle,
        _guard: guard,
        _route: route,
        done: false,
    };
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        if state.done {
            return None;
        }
        loop {
            match tokio::time::timeout(state.idle, state.stream.next()).await {
                Ok(Some(Ok(frame))) => {
                    if let Some(data) = frame.data_ref() {
                        return Some((
                            Ok::<Bytes, io::Error>(data.clone()),
                            state,
                        ));
                    }
                }
                Ok(Some(Err(_))) => {
                    state.done = true;
                    return Some((
                        Err(io::Error::other("upstream response read failed")),
                        state,
                    ));
                }
                Ok(None) => {
                    return None;
                }
                Err(_) => {
                    state.done = true;
                    return Some((
                        Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "upstream response idle timeout",
                        )),
                        state,
                    ));
                }
            }
        }
    });
    Body::from_stream(stream.fuse())
}

//! Filesystem watcher and debounced site reload thread.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::event::EventKind;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::registry::SiteRegistry;
use crate::{HostConfig, HostError};

const JOIN_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) struct ReloadWatcher {
    watcher: Option<RecommendedWatcher>,
    tx: Option<Sender<ReloadMessage>>,
    join: Option<JoinHandle<()>>,
    done_rx: Option<mpsc::Receiver<()>>,
    stopped: bool,
}

impl ReloadWatcher {
    pub(crate) fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        // Dropping the watcher stops filesystem events and drops its sender
        // clone; dropping our sender closes the channel.
        self.watcher.take();
        self.tx.take();
        let mut finished = false;
        if let Some(done_rx) = self.done_rx.take() {
            finished = done_rx.recv_timeout(JOIN_TIMEOUT).is_ok();
        }
        if finished && let Some(join) = self.join.take() {
            let _ = join.join();
        }
        // If the bounded wait timed out, dropping JoinHandle detaches the
        // thread instead of blocking shutdown indefinitely.
    }
}

impl Drop for ReloadWatcher {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[derive(Debug)]
enum ReloadMessage {
    Site(String),
    Rescan,
}

pub(crate) fn spawn_reload_watcher(
    config: Arc<HostConfig>,
    registry: Arc<SiteRegistry>,
) -> Result<ReloadWatcher, HostError> {
    let (tx, rx) = mpsc::channel::<ReloadMessage>();
    let watcher_root = config.sites_root.clone();
    let handler_tx = tx.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| match res {
        Ok(event) => {
            for message in classify_event(&watcher_root, &event) {
                let _ = handler_tx.send(message);
            }
        }
        Err(err) => {
            tracing::error!(error = %err, "site watcher error");
        }
    })
    .map_err(|err| HostError::Io(format!("failed to create site watcher: {err}")))?;
    watcher
        .watch(&config.sites_root, RecursiveMode::Recursive)
        .map_err(|err| {
            HostError::Io(format!(
                "failed to watch sites root {}: {err}",
                config.sites_root.display()
            ))
        })?;

    let (done_tx, done_rx) = mpsc::channel::<()>();
    let thread_config = config.clone();
    let thread_registry = registry.clone();
    let join = std::thread::Builder::new()
        .name("tessera-reload".to_string())
        .spawn(move || {
            reload_loop(rx, thread_config, thread_registry);
            let _ = done_tx.send(());
        })
        .map_err(|err| HostError::Io(format!("failed to spawn site reload thread: {err}")))?;

    Ok(ReloadWatcher {
        watcher: Some(watcher),
        tx: Some(tx),
        join: Some(join),
        done_rx: Some(done_rx),
        stopped: false,
    })
}

fn reload_loop(
    rx: mpsc::Receiver<ReloadMessage>,
    config: Arc<HostConfig>,
    registry: Arc<SiteRegistry>,
) {
    let debounce = config.watch_debounce;
    let mut pending_sites: BTreeSet<String> = BTreeSet::new();
    let mut pending_rescan = false;

    while let Ok(first) = rx.recv() {
        apply_message(first, &mut pending_sites, &mut pending_rescan);
        let mut last_event = Instant::now();
        let mut disconnected = false;
        loop {
            let remaining = debounce.saturating_sub(last_event.elapsed());
            if remaining.is_zero() {
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(message) => {
                    apply_message(message, &mut pending_sites, &mut pending_rescan);
                    last_event = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            break;
        }

        if pending_rescan {
            pending_rescan = false;
            registry.rescan();
        }
        for site in std::mem::take(&mut pending_sites) {
            registry.reload_site(&site);
        }
    }
}

fn apply_message(
    message: ReloadMessage,
    pending_sites: &mut BTreeSet<String>,
    pending_rescan: &mut bool,
) {
    match message {
        ReloadMessage::Site(site) => {
            pending_sites.insert(site);
        }
        ReloadMessage::Rescan => {
            *pending_rescan = true;
        }
    }
}

fn classify_event(sites_root: &Path, event: &Event) -> Vec<ReloadMessage> {
    if matches!(event.kind, EventKind::Access(_)) {
        return Vec::new();
    }
    let mut messages = Vec::new();
    for path in &event.paths {
        let Ok(relative) = path.strip_prefix(sites_root) else {
            continue;
        };
        let mut components = relative.components();
        let Some(first) = components.next() else {
            messages.push(ReloadMessage::Rescan);
            continue;
        };
        let Some(site_name) = first.as_os_str().to_str() else {
            continue;
        };
        if site_name.is_empty() || site_name.starts_with('.') {
            continue;
        }
        match components.next() {
            None => messages.push(ReloadMessage::Site(site_name.to_string())),
            Some(second) => {
                let second = second.as_os_str().to_string_lossy();
                let relevant = matches!(
                    second.as_ref(),
                    "site.toml"
                        | "index.js"
                        | "index.wasm"
                        | "lib"
                        | "templates"
                        | "public"
                        | "frontend"
                );
                if relevant {
                    messages.push(ReloadMessage::Site(site_name.to_string()));
                }
            }
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{ModifyKind, RemoveKind};

    #[test]
    fn frontend_changes_trigger_site_reload() {
        let root = Path::new("/sites");
        let event = Event {
            kind: EventKind::Modify(ModifyKind::Any),
            paths: vec![root.join("demo/frontend/components/card.js")],
            attrs: Default::default(),
        };
        let messages = classify_event(root, &event);
        assert!(
            matches!(messages.as_slice(), [ReloadMessage::Site(site)] if site == "demo"),
            "{messages:?}"
        );

        let removed = Event {
            kind: EventKind::Remove(RemoveKind::Any),
            paths: vec![root.join("demo/frontend/index.js")],
            attrs: Default::default(),
        };
        let messages = classify_event(root, &removed);
        assert!(matches!(messages.as_slice(), [ReloadMessage::Site(site)] if site == "demo"));
    }
}

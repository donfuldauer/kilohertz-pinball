//! Hot reload, I/O-worker side (§4 Subphase 4.2 deliverable 3).
//!
//! [`ReloadWatcher`] watches the script's directory with `notify` (so editors
//! that save by rename are seen), reads the file after a change, syntax-checks
//! it with [`syntax_check`] and returns the new source from
//! [`ReloadWatcher::poll`]. The sim thread then calls
//! `TableScriptBackend::apply_reload` at a tick boundary. File I/O happens
//! only here, never on the sim thread.
//!
//! An editor that saves in place truncates the file and then writes it, so a
//! read can fall in between. An empty file is therefore never returned (to
//! blank a script, leave a comment in it). A partly written file is
//! returned if that part happens to compile; the full text follows.

use notify::event::{AccessKind, AccessMode, EventKind};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use pin_core::ScriptError;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

/// Compiles `src` (text mode only; bytecode is rejected) without running it.
pub fn syntax_check(src: &[u8]) -> Result<(), ScriptError> {
    super::sandbox::syntax_check(src)
}

/// Watches one script file. See the module docs.
pub struct ReloadWatcher {
    // Dropping the watcher stops the notify thread.
    _watcher: RecommendedWatcher,
    rx: Receiver<notify::Result<Event>>,
    path: PathBuf,
    file_name: OsString,
    dirty: bool,
    last: Option<Vec<u8>>,
    last_error: Option<ScriptError>,
}

impl std::fmt::Debug for ReloadWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReloadWatcher")
            .field("path", &self.path)
            .field("dirty", &self.dirty)
            .field("last_error", &self.last_error)
            .finish_non_exhaustive()
    }
}

fn io_err(path: &Path, e: impl std::fmt::Display) -> ScriptError {
    ScriptError::Load(format!("{}: {e}", path.display()))
}

/// True for events raised by reading a file. The watcher's own read raises
/// them too (inotify reports every open), so acting on them would re-read an
/// unchanged file for ever. A close after writing is not one.
fn is_read_access(kind: &EventKind) -> bool {
    matches!(kind, EventKind::Access(a) if *a != AccessKind::Close(AccessMode::Write))
}

impl ReloadWatcher {
    /// Starts watching `path` (its directory must exist). The current
    /// contents, if any, count as already delivered.
    pub fn new(path: impl AsRef<Path>) -> Result<Self, ScriptError> {
        let path = path.as_ref().to_path_buf();
        let file_name = path
            .file_name()
            .ok_or_else(|| io_err(&path, "not a file path"))?
            .to_os_string();
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let (tx, rx) = channel();
        let mut watcher = notify::recommended_watcher(tx).map_err(|e| io_err(&path, e))?;
        watcher
            .watch(&dir, RecursiveMode::NonRecursive)
            .map_err(|e| io_err(&dir, e))?;
        let last = std::fs::read(&path).ok();
        Ok(Self {
            _watcher: watcher,
            rx,
            path,
            file_name,
            dirty: false,
            last,
            last_error: None,
        })
    }

    /// The watched file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The error from the most recent rejected change (syntax error or
    /// watcher error), cleared when a change is accepted.
    pub fn last_error(&self) -> Option<&ScriptError> {
        self.last_error.as_ref()
    }

    /// Marks the file for a re-read if `ev` names it and is not a mere read
    /// access, or if events may have been lost (a rescan notice or a watcher
    /// error).
    fn absorb(&mut self, ev: notify::Result<Event>) {
        match ev {
            Ok(ev) => {
                if ev.need_rescan()
                    || (!is_read_access(&ev.kind)
                        && ev
                            .paths
                            .iter()
                            .any(|p| p.file_name() == Some(self.file_name.as_os_str())))
                {
                    self.dirty = true;
                }
            }
            Err(e) => {
                self.last_error = Some(io_err(&self.path, e));
                self.dirty = true;
            }
        }
    }

    /// Non-blocking: drains pending file events and, if the file changed to
    /// new contents that compile, returns them. Unchanged contents, an empty
    /// file (see the module docs), an unreadable file (retried on the next
    /// poll) and syntax errors (kept in [`Self::last_error`]) return `None`.
    pub fn poll(&mut self) -> Option<Vec<u8>> {
        while let Ok(ev) = self.rx.try_recv() {
            self.absorb(ev);
        }
        self.take_change()
    }

    /// Like [`Self::poll`], but blocks for up to `timeout` until a change is
    /// accepted (for an I/O worker loop, or tests that must not sleep).
    pub fn wait(&mut self, timeout: Duration) -> Option<Vec<u8>> {
        if let Some(src) = self.poll() {
            return Some(src);
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(ev) => {
                    self.absorb(ev);
                    if let Some(src) = self.poll() {
                        return Some(src);
                    }
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    return self.poll();
                }
            }
        }
    }

    /// Re-reads the file now, as if a change event had arrived.
    pub fn force_check(&mut self) -> Option<Vec<u8>> {
        self.dirty = true;
        self.poll()
    }

    fn take_change(&mut self) -> Option<Vec<u8>> {
        if !self.dirty {
            return None;
        }
        let src = std::fs::read(&self.path).ok()?;
        self.dirty = false;
        if src.is_empty() {
            // Truncated by a save in progress: the write brings a new event.
            return None;
        }
        if self.last.as_deref() == Some(src.as_slice()) {
            return None;
        }
        match syntax_check(&src) {
            Ok(()) => {
                self.last = Some(src.clone());
                self.last_error = None;
                Some(src)
            }
            Err(e) => {
                // Forget the last good text so reverting to it is delivered.
                self.last = None;
                self.last_error = Some(e);
                None
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use notify::event::{DataChange, Flag, ModifyKind};

    /// A watcher fed only `ev`, after its file changed from `x = 1` to
    /// `x = 2` without an event naming the file.
    fn poll_after(name: &str, ev: notify::Result<Event>) -> Option<Vec<u8>> {
        let dir =
            std::env::temp_dir().join(format!("pin_script_reload_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rules.lua");
        std::fs::write(&path, b"x = 1").unwrap();
        let mut w = ReloadWatcher::new(&path).unwrap();
        let (tx, rx) = channel();
        w.rx = rx;
        std::fs::write(&path, b"x = 2").unwrap();
        tx.send(ev).unwrap();
        let got = w.poll();
        drop(w);
        std::fs::remove_dir_all(&dir).unwrap();
        got
    }

    #[test]
    fn rescan_notice_rereads_the_file() {
        let ev = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert_eq!(poll_after("rescan", Ok(ev)).as_deref(), Some(&b"x = 2"[..]));
    }

    #[test]
    fn watcher_error_rereads_the_file() {
        let e = notify::Error::generic("event lost");
        assert_eq!(poll_after("error", Err(e)).as_deref(), Some(&b"x = 2"[..]));
    }

    #[test]
    fn event_for_another_file_is_ignored() {
        let ev = Event::new(EventKind::Any).add_path(PathBuf::from("other.lua"));
        assert_eq!(poll_after("other", Ok(ev)), None);
    }

    /// An event of `kind` naming the watched file.
    fn rules_event(kind: EventKind) -> notify::Result<Event> {
        Ok(Event::new(kind).add_path(PathBuf::from("rules.lua")))
    }

    /// Reading the file raises these (on Linux, also for the watcher's own
    /// read), so re-reading on them would never end.
    #[test]
    fn read_access_does_not_reread_the_file() {
        for (name, kind) in [
            ("open", AccessKind::Open(AccessMode::Any)),
            ("read", AccessKind::Read),
            ("close_read", AccessKind::Close(AccessMode::Read)),
        ] {
            let ev = rules_event(EventKind::Access(kind));
            assert_eq!(poll_after(name, ev), None, "{name}");
        }
    }

    #[test]
    fn modifying_events_reread_the_file() {
        for (name, kind) in [
            (
                "close_write",
                EventKind::Access(AccessKind::Close(AccessMode::Write)),
            ),
            (
                "modify",
                EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            ),
            ("any", EventKind::Any),
        ] {
            let got = poll_after(name, rules_event(kind));
            assert_eq!(got.as_deref(), Some(&b"x = 2"[..]), "{name}");
        }
    }
}

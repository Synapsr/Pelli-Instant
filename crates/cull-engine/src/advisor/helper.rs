//! The `pelli-advisor` process (`crates/cull-advisor`): started with the
//! advisor pack's two files, one JSON line per request on its standard
//! input, one per event on its standard output. It quits when its standard
//! input closes: when the engine stops it, and when the app quits or
//! crashes (the pipe closes with it).

use crate::redact::redact;
use crossbeam_channel::{Receiver, RecvTimeoutError};
use cull_advisor::{Device, Event, Request};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Last lines of the helper's standard error, for the failure message.
const STDERR_LINES: usize = 12;

/// The helper's builds, to try in this order: on Windows the Vulkan one
/// (`pelli-advisor.exe`, the GPU), then the processor's
/// (`pelli-advisor-cpu.exe`, for a computer without Vulkan, where the first
/// cannot even start); elsewhere one (Metal on a Mac). Next to the app's
/// executable (`Contents/MacOS` of the app, the install folder on Windows).
/// Debug builds take `PELLI_ADVISOR_BIN` instead when set, else also the
/// release build of the workspace (`cargo build --release -p cull-advisor
/// --features runtime`).
pub(crate) fn binaries() -> Vec<PathBuf> {
    let names: &[&str] =
        if cfg!(windows) { &["pelli-advisor.exe", "pelli-advisor-cpu.exe"] } else { &["pelli-advisor"] };
    let mut found = Vec::new();
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("PELLI_ADVISOR_BIN").map(PathBuf::from).filter(|p| p.is_file()) {
        return vec![p];
    }
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    for name in names {
        if let Some(p) = beside.as_ref().map(|d| d.join(name)).filter(|p| p.is_file()) {
            found.push(p);
            continue;
        }
        #[cfg(debug_assertions)]
        {
            let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release").join(name);
            if p.is_file() {
                found.push(p);
            }
        }
    }
    found
}

/// How the helper runs the model.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Mode {
    /// Never the GPU: after a graphics driver failed here.
    pub cpu: bool,
    pub threads: usize,
}

/// What can run the model on this computer (`pelli-advisor --devices`),
/// from the first build that answers; `None` when none does.
pub(crate) fn probe_devices(bins: &[PathBuf]) -> Option<Vec<Device>> {
    for bin in bins {
        let mut cmd = Command::new(bin);
        cmd.arg("--devices").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let Ok(mut child) = cmd.spawn() else { continue };
        let stdout = child.stdout.take();
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut out) = stdout {
                let _ = std::io::Read::read_to_string(&mut out, &mut text);
            }
            let _ = tx.send(text);
        });
        // A GPU driver can take a few seconds to answer; a stuck one is killed.
        let text = rx.recv_timeout(Duration::from_secs(20)).unwrap_or_default();
        let _ = child.kill();
        let _ = child.wait();
        let line = text.lines().rev().find(|l| l.trim_start().starts_with('['));
        if let Some(list) = line.and_then(|l| serde_json::from_str::<Vec<Device>>(l).ok()) {
            return Some(list);
        }
        log::info!("advisor: {} lists no device", bin.file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
    }
    None
}

/// What the helper says: an event, or its output closing (it quit).
#[derive(Debug)]
pub(crate) enum Line {
    Event(Event),
    Closed,
}

pub(crate) struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Line>,
    stderr: Arc<Mutex<VecDeque<String>>>,
}

impl Helper {
    /// Start the helper and wait for its model to load (`Ready`): the load
    /// time in milliseconds and the device it runs on. Errors carry what the
    /// helper said.
    pub(crate) fn start(
        bin: &Path,
        model: &Path,
        mmproj: &Path,
        mode: Mode,
        timeout: Duration,
    ) -> Result<(Helper, u64, String), String> {
        let mut cmd = Command::new(bin);
        cmd.arg("--model").arg(model).arg("--mmproj").arg(mmproj);
        cmd.arg("--threads").arg(mode.threads.to_string());
        // Room for a conversation: the image, the facts and a few exchanges.
        cmd.arg("--ctx").arg("6144");
        if mode.cpu {
            cmd.arg("--cpu");
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot start the advisor: {e}"))?;
        let stdout = child.stdout.take().ok_or("no output from the advisor")?;
        let stderr_pipe = child.stderr.take();
        let (tx, rx) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("advisor-out".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    match serde_json::from_str::<Event>(&line) {
                        Ok(e) => {
                            if tx.send(Line::Event(e)).is_err() {
                                return;
                            }
                        }
                        Err(_) => log::debug!("advisor: unexpected output: {}", redact(&line)),
                    }
                }
                let _ = tx.send(Line::Closed);
            })
            .map_err(|e| e.to_string())?;
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(pipe) = stderr_pipe {
            let keep = stderr.clone();
            let _ = std::thread::Builder::new().name("advisor-err".into()).spawn(move || {
                for line in BufReader::new(pipe).lines() {
                    let Ok(line) = line else { break };
                    let mut k = keep.lock();
                    if k.len() == STDERR_LINES {
                        k.pop_front();
                    }
                    k.push_back(line);
                }
            });
        }
        let mut helper = Helper { stdin: child.stdin.take(), child, lines: rx, stderr };
        let deadline = Instant::now() + timeout;
        loop {
            match helper.recv(deadline.saturating_duration_since(Instant::now())) {
                Some(Line::Event(Event::Ready { load_ms, device, .. })) => return Ok((helper, load_ms, device)),
                Some(Line::Event(Event::Failed { message, .. })) => {
                    helper.stop();
                    return Err(message);
                }
                Some(Line::Event(_)) => {}
                Some(Line::Closed) => {
                    let why = helper.why_closed();
                    helper.stop();
                    return Err(why);
                }
                None => {
                    helper.stop();
                    return Err(format!("the advisor did not start within {} s", timeout.as_secs()));
                }
            }
        }
    }

    pub(crate) fn send(&mut self, request: &Request) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("the advisor is stopped")?;
        let line = serde_json::to_string(request).map_err(|e| e.to_string())?;
        writeln!(stdin, "{line}").and_then(|_| stdin.flush()).map_err(|e| format!("the advisor stopped: {e}"))
    }

    /// The next line within `timeout`; `None` on timeout.
    pub(crate) fn recv(&self, timeout: Duration) -> Option<Line> {
        match self.lines.recv_timeout(timeout) {
            Ok(l) => Some(l),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Line::Closed),
        }
    }

    /// Why the helper quit: its exit status and its last messages.
    pub(crate) fn why_closed(&mut self) -> String {
        let status = self.child.wait_timeout_ms(2000).map(|s| s.to_string()).unwrap_or_else(|| "still running".into());
        let tail: Vec<String> = self.stderr.lock().iter().cloned().collect();
        redact(&format!(
            "the advisor quit ({status}){}",
            if tail.is_empty() { String::new() } else { format!(": {}", tail.join(" | ")) }
        ))
    }

    /// Close its input (it quits on its own), then kill it after 3 s.
    pub(crate) fn stop(&mut self) {
        self.stdin = None;
        if self.child.wait_timeout_ms(3000).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.stop();
        }
    }
}

trait WaitTimeout {
    fn wait_timeout_ms(&mut self, ms: u64) -> Option<std::process::ExitStatus>;
}

impl WaitTimeout for Child {
    fn wait_timeout_ms(&mut self, ms: u64) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + Duration::from_millis(ms);
        loop {
            match self.try_wait() {
                Ok(Some(s)) => return Some(s),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
                _ => return None,
            }
        }
    }
}

//! Best-effort Tailscale exposure for the HTTP MCP transport.
//!
//! On `pelli-cull mcp --http` the server tries to publish itself with
//! Tailscale Funnel (public HTTPS URL) so a remote MCP client can reach
//! it; `--tailscale-serve` publishes to the tailnet only instead, and
//! `--no-funnel` disables exposure entirely. Exposure is always
//! best-effort: any failure (no CLI, not logged in, Funnel not enabled
//! for the tailnet, an existing Funnel/Serve configuration we must not
//! overwrite) leaves the server on 127.0.0.1 and prints the exact
//! prerequisites. Only a mapping this process created is torn down on
//! shutdown.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exposure {
    /// Public internet via Tailscale Funnel (default in HTTP mode).
    Funnel,
    /// Tailnet only via Tailscale Serve.
    Serve,
    /// Localhost only.
    None,
}

/// A live exposure created by this process; torn down on drop/shutdown.
pub struct ExposureHandle {
    kind: Exposure,
    pub url: Option<String>,
    created: bool,
}

impl ExposureHandle {
    fn local(kind: Exposure) -> Self {
        ExposureHandle { kind, url: None, created: false }
    }

    /// Remove only the mapping we created (`--https=443 off` for the
    /// default handler). Never `serve reset`: that would delete other
    /// services' configuration.
    pub fn teardown(&self) {
        if !self.created {
            return;
        }
        let sub = match self.kind {
            Exposure::Funnel => "funnel",
            Exposure::Serve => "serve",
            Exposure::None => return,
        };
        match run_tailscale(&[sub, "--https=443", "off"], Duration::from_secs(10)) {
            Ok(out) if out.success => eprintln!("tailscale {sub}: mapping removed"),
            Ok(out) => eprintln!("tailscale {sub}: teardown failed: {}", first_line(&out.stderr)),
            Err(e) => eprintln!("tailscale {sub}: teardown failed: {e}"),
        }
    }
}

const PREREQUISITES: &str = "\
Tailscale Funnel prerequisites (admin console, once per tailnet):
  1. MagicDNS enabled (DNS page) and HTTPS certificates enabled.
  2. Funnel allowed for this node in the ACL policy, e.g.
       \"nodeAttrs\": [{ \"target\": [\"autogroup:member\"], \"attr\": [\"funnel\"] }]
  3. This machine logged in: tailscale up
Then restart `pelli-cull mcp --http`. Serving on 127.0.0.1 only for now.";

/// Try to expose `port`; always returns a handle (possibly local-only).
pub fn expose(kind: Exposure, port: u16) -> ExposureHandle {
    if kind == Exposure::None {
        return ExposureHandle::local(kind);
    }
    let sub = if kind == Exposure::Funnel { "funnel" } else { "serve" };
    match expose_inner(kind, sub, port) {
        Ok(handle) => handle,
        Err(reason) => {
            eprintln!("tailscale {sub}: not exposed ({reason})");
            if kind == Exposure::Funnel {
                eprintln!("{PREREQUISITES}");
            } else {
                eprintln!("Serving on 127.0.0.1 only for now (is `tailscale up` done?).");
            }
            ExposureHandle::local(kind)
        }
    }
}

fn expose_inner(kind: Exposure, sub: &str, port: u16) -> Result<ExposureHandle, String> {
    if find_tailscale().is_none() {
        return Err("tailscale CLI not found in PATH".into());
    }
    // Preflight 1: logged in? (Also proves this is the real CLI: shims
    // without `status --json` / `funnel` fail here and we degrade.)
    let status = run_tailscale(&["status", "--json"], Duration::from_secs(5))?;
    if !status.success {
        return Err(format!("`tailscale status --json` failed: {}", first_line(&status.stderr)));
    }
    let status_json: serde_json::Value =
        serde_json::from_str(&status.stdout).map_err(|_| "unexpected `tailscale status --json` output".to_string())?;
    let backend = status_json.get("BackendState").and_then(|v| v.as_str()).unwrap_or("");
    if backend != "Running" {
        return Err(format!("tailscale backend state is {backend:?}, not Running (run `tailscale up`)"));
    }
    let dns_name = status_json
        .pointer("/Self/DNSName")
        .and_then(|v| v.as_str())
        .map(|s| s.trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty());

    // Preflight 2: existing configuration. Never overwrite someone
    // else's handler, and never tear down a mapping we did not create.
    let before = run_tailscale(&[sub, "status", "--json"], Duration::from_secs(5))
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout)
        .or_else(|| run_tailscale(&[sub, "status"], Duration::from_secs(5)).ok().filter(|o| o.success).map(|o| o.stdout))
        .unwrap_or_default();
    if mentions_port(&before, port) {
        let url = extract_https_url(&before).or_else(|| dns_name.as_ref().map(|d| format!("https://{d}/")));
        eprintln!(
            "tailscale {sub}: port {port} is already exposed{} (left as-is; not torn down on exit)",
            url.as_ref().map(|u| format!(" at {u}")).unwrap_or_default()
        );
        return Ok(ExposureHandle { kind, url, created: false });
    }
    if has_other_handlers(&before) {
        return Err(format!(
            "an existing `tailscale {sub}` configuration is present; refusing to overwrite it \
             (inspect with `tailscale {sub} status`)"
        ));
    }

    // Create the mapping in the background (`--bg` survives the CLI exit;
    // we remove it ourselves on shutdown).
    let port_arg = port.to_string();
    let created = run_tailscale(&[sub, "--bg", &port_arg], Duration::from_secs(20))?;
    if !created.success {
        let detail = first_line(&created.stderr);
        let detail = if detail.is_empty() { first_line(&created.stdout) } else { detail };
        return Err(format!("`tailscale {sub} --bg {port}` failed: {detail}"));
    }

    // Read the real URL back from status; never guess a hostname. The
    // DNSName fallback also comes from `status --json`, not from us.
    let after = run_tailscale(&[sub, "status", "--json"], Duration::from_secs(5))
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout)
        .or_else(|| run_tailscale(&[sub, "status"], Duration::from_secs(5)).ok().filter(|o| o.success).map(|o| o.stdout))
        .unwrap_or_default();
    let url = extract_https_url(&after)
        .or_else(|| extract_https_url(&created.stdout))
        .or_else(|| dns_name.as_ref().map(|d| format!("https://{d}/")));
    match &url {
        Some(u) => eprintln!("tailscale {sub}: MCP endpoint {u}mcp (bearer token required)"),
        None => eprintln!("tailscale {sub}: mapping created for port {port}; see `tailscale {sub} status` for the URL"),
    }
    Ok(ExposureHandle { kind, url, created: true })
}

fn mentions_port(status: &str, port: u16) -> bool {
    // Handlers name the target as `127.0.0.1:<port>`, `localhost:<port>`
    // or `http://127.0.0.1:<port>` in both text and JSON status.
    let needle = format!(":{port}");
    status.lines().any(|line| {
        line.contains(&needle)
            && (line.contains("127.0.0.1") || line.contains("localhost") || line.contains("Proxy") || line.contains("proxy"))
    })
}

fn has_other_handlers(status: &str) -> bool {
    let text = status.trim();
    if text.is_empty() {
        return false;
    }
    // JSON status: a non-empty Web/TCP object means handlers exist.
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        for key in ["Web", "TCP", "AllowFunnel"] {
            if let Some(obj) = v.get(key).and_then(|x| x.as_object()) {
                if !obj.is_empty() {
                    return true;
                }
            }
        }
        return false;
    }
    // Text status: "No serve config" / "Funnel is not enabled" style
    // messages mean empty; a URL or handler line means configured.
    let lower = text.to_lowercase();
    if lower.contains("no serve") || lower.contains("not enabled") || lower.contains("no funnel") {
        return false;
    }
    lower.contains("https://") || lower.contains("proxy") || lower.contains("|--")
}

fn extract_https_url(text: &str) -> Option<String> {
    let start = text.find("https://")?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ')' || c == ']')
        .unwrap_or(rest.len());
    let url = rest[..end].trim_end_matches(|c| c == '.' || c == ',');
    // Normalise to a trailing slash so callers can append `mcp`.
    Some(if url.ends_with('/') { url.to_string() } else { format!("{url}/") })
}

fn first_line(s: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(300).collect()
}

fn find_tailscale() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(if cfg!(windows) { "tailscale.exe" } else { "tailscale" });
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

struct Output {
    success: bool,
    stdout: String,
    stderr: String,
}

/// Run the tailscale CLI with a hard timeout (killed on expiry): a hung
/// CLI must never hang server startup or shutdown.
fn run_tailscale(args: &[&str], timeout: Duration) -> Result<Output, String> {
    let bin = find_tailscale().ok_or("tailscale CLI not found in PATH")?;
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run tailscale: {e}"))?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("`tailscale {}` timed out after {}s", args.join(" "), timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("cannot wait for tailscale: {e}")),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    Ok(Output { success: status.success(), stdout, stderr })
}

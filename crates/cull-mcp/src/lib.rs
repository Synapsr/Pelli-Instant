//! Model Context Protocol server for the Pelli Instant engine.
//!
//! A deliberately small, allowlisted tool surface (9 tools) over the same
//! local bootstrap as `pelli-cull analyze`: `secrets: None`, a null event
//! sink, and `Engine::start_services` is never called, so the MCP server
//! sends no telemetry and performs no licence check. Analysis therefore
//! runs in Standard precision (Maximum needs Plus in the app path; use
//! `pelli-cull analyze --precision maximum` for a prepared pack).
//!
//! There is no generic command dispatch and no export, upload, account,
//! checkout or file-serving tool: an MCP client can list projects, read
//! scores, analyse an allowed folder, set marks, recompute decisions and
//! cancel an analysis it started. Thumbnail/cover URLs (local paths) are
//! stripped from every result.
//!
//! Protocol: the JSON-RPC subset of MCP (`initialize`, `ping`,
//! `tools/list`, `tools/call`, notifications) is implemented directly
//! instead of depending on an MCP SDK: the surface is nine tools, the
//! HTTP transport needs custom auth/rate-limiting anyway, and this keeps
//! the dependency tree (and `THIRD_PARTY_NOTICES.md`) unchanged. rmcp
//! 3.16.0 (MSRV 1.88) was evaluated; swapping it in later only touches
//! this module's dispatch layer.
//!
//! Freshness: every read/write tool opens a fresh [`Engine`] so results
//! never come from a stale in-memory project cache when the desktop app
//! wrote to the same library meanwhile. The one exception is analysis
//! jobs: `analyze_folder`/`cancel_analysis` share a long-lived engine,
//! because the running-job registry lives in the engine instance.
//! `open_folder` drops the cached project state, so a job always starts
//! from the database.

pub mod funnel;
pub mod http;

use cull_engine::cull_types::{Sensitivity};
use cull_engine::view::MarkPatch;
use cull_engine::{Engine, EngineConfig, NullSink};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Debug, Clone)]
pub struct McpConfig {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub models_dir: PathBuf,
    pub pack_dir: Option<PathBuf>,
    /// Canonicalised roots `analyze_folder` may open. Empty = unrestricted
    /// on stdio (local, trusted), refused in HTTP mode.
    pub allowed_roots: Vec<PathBuf>,
    /// True in HTTP mode: `analyze_folder` requires a non-empty allowlist.
    pub require_allowlist: bool,
}

pub struct McpServer {
    config: McpConfig,
    /// Long-lived engine for analysis jobs only (see module docs).
    jobs: Mutex<Option<Arc<Engine>>>,
    started: Mutex<HashSet<String>>,
    /// Every engine ever opened, kept alive for the process lifetime.
    /// cull-ml warms models on background threads owned by the engine's
    /// runtime; dropping an Engine while those threads run segfaults
    /// (verified: intermittent exit 139 after a single `server_info`).
    /// Engines are cheap to keep (model weights live in shared runtime
    /// singletons) and a server process opens a bounded number.
    pool: Mutex<Vec<Arc<Engine>>>,
    /// Set once the first engine's model warm-up has settled (see
    /// `fresh_engine`).
    warmed: std::sync::atomic::AtomicBool,
}

impl McpServer {
    pub fn new(config: McpConfig) -> Arc<Self> {
        Arc::new(McpServer {
            config,
            jobs: Mutex::new(None),
            started: Mutex::new(HashSet::new()),
            pool: Mutex::new(Vec::new()),
            warmed: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub fn config(&self) -> &McpConfig {
        &self.config
    }

    /// Bootstrap exactly like `pelli-cull analyze`: no secrets, null sink,
    /// services (telemetry/licence) never started.
    fn fresh_engine(&self) -> Result<Arc<Engine>, String> {
        let engine = Engine::open(EngineConfig {
            data_dir: self.config.data_dir.clone(),
            cache_dir: self.config.cache_dir.clone(),
            models_dir: self.config.models_dir.clone(),
            pack_dir: self.config.pack_dir.clone(),
            url_mapper: Arc::new(|p: &Path| p.display().to_string()),
            events: Arc::new(NullSink),
            secrets: None,
        })
        .map_err(|e| e.to_string())?;
        // Never dropped (see `pool` docs): kept for the process lifetime.
        self.pool.lock().unwrap_or_else(|e| e.into_inner()).push(engine.clone());
        if !self.warmed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            // cull-ml warms the models on background threads after the
            // first Engine::open; exiting the process while they run
            // segfaults inside ORT (verified: immediate stdin EOF after
            // one server_info crashed ~60% of runs; a settle made it
            // 3/3 clean; upstream `analyze` never sees this because
            // analysis blocks on the models). Pay the settle once, on
            // the first call, so every later shutdown is safe.
            std::thread::sleep(Duration::from_secs(3));
        }
        Ok(engine)
    }

    fn job_engine(&self) -> Result<Arc<Engine>, String> {
        let mut slot = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = slot.as_ref() {
            return Ok(e.clone());
        }
        let engine = self.fresh_engine()?;
        *slot = Some(engine.clone());
        Ok(engine)
    }

    fn running_projects(&self) -> Vec<String> {
        let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(engine) = jobs.as_ref() else { return Vec::new() };
        let mut started = self.started.lock().unwrap_or_else(|e| e.into_inner());
        started.retain(|id| engine.is_running(id));
        started.iter().cloned().collect()
    }

    // -- JSON-RPC / MCP dispatch ------------------------------------------

    /// Handle one JSON-RPC message. `None` = notification, no reply.
    pub fn handle(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return id.map(|id| rpc_error(id, -32600, "invalid request: missing method"));
        };
        if id.is_none() {
            // Notification (initialized, cancelled, …): nothing to do.
            return None;
        }
        let id = id.unwrap();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_definitions() })),
            "tools/call" => self.call_tool(&params),
            _ => return Some(rpc_error(id, -32601, &format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
            Err((code, message)) => rpc_error(id, code, &message),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
        let version = if PROTOCOL_VERSIONS.contains(&asked) { asked } else { PROTOCOL_VERSIONS[1] };
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "pelli-cull", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "Local Pelli Instant photo culling. list_projects, then culling_queue / photo_scores; set_marks records picks/rejects/ratings. analyze_folder starts Standard-precision analysis of an allowed folder."
        })
    }

    fn call_tool(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        if !TOOL_NAMES.contains(&name) {
            return Err((-32602, format!("unknown tool: {name}")));
        }
        match self.run_tool(name, &args) {
            Ok(value) => Ok(json!({
                "content": [{ "type": "text", "text": value.to_string() }],
                "structuredContent": value,
                "isError": false
            })),
            Err(message) => Ok(json!({
                "content": [{ "type": "text", "text": message }],
                "isError": true
            })),
        }
    }

    fn run_tool(&self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "server_info" => self.server_info(),
            "list_projects" => self.list_projects(),
            "get_project" => self.get_project(args),
            "culling_queue" => self.culling_queue(args),
            "photo_scores" => self.photo_scores(args),
            "analyze_folder" => self.analyze_folder(args),
            "set_marks" => self.set_marks(args),
            "recompute" => self.recompute(args),
            "cancel_analysis" => self.cancel_analysis(args),
            _ => Err(format!("unknown tool: {name}")),
        }
    }

    // -- tools -------------------------------------------------------------

    fn server_info(&self) -> Result<Value, String> {
        let engine = self.fresh_engine()?;
        let (caps, err) = engine.models_status();
        Ok(json!({
            "name": "pelli-cull",
            "version": env!("CARGO_PKG_VERSION"),
            "precision": "standard",
            "models": {
                "faces": caps.faces, "eyes": caps.eyes, "embeddings": caps.embeddings,
                "aesthetic": caps.aesthetic, "textSearch": caps.text_search,
                "error": err
            },
            "runningProjects": self.running_projects(),
            "analyzeFolder": {
                "allowlistRequired": self.config.require_allowlist,
                "allowedRoots": self.config.allowed_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>()
            },
            "tools": TOOL_NAMES,
        }))
    }

    fn list_projects(&self) -> Result<Value, String> {
        let engine = self.fresh_engine()?;
        let running: HashSet<String> = self.running_projects().into_iter().collect();
        let projects = busy_retry(|| engine.list_projects())?;
        let mut out = Vec::with_capacity(projects.len());
        for p in &projects {
            let mut v = strip_local_urls(serde_json::to_value(p).map_err(|e| e.to_string())?);
            v["running"] = json!(running.contains(&p.id));
            out.push(v);
        }
        Ok(json!({ "projects": out }))
    }

    fn get_project(&self, args: &Value) -> Result<Value, String> {
        let id = req_str(args, "projectId")?;
        let limit = opt_usize(args, "limit", 200).min(1000);
        let offset = opt_usize(args, "offset", 0);
        let decision = args.get("decision").and_then(Value::as_str);
        let engine = self.fresh_engine()?;
        let data = busy_retry(|| engine.get_project(id))?;
        let total = data.photos.len();
        let photos: Vec<Value> = data
            .photos
            .iter()
            .filter(|p| decision.is_none_or(|d| decision_key(p.decision) == d))
            .skip(offset)
            .take(limit)
            .map(|p| strip_local_urls(serde_json::to_value(p).unwrap_or(Value::Null)))
            .collect();
        Ok(json!({
            "project": strip_local_urls(serde_json::to_value(&data.project).map_err(|e| e.to_string())?),
            "running": self.running_projects().iter().any(|r| r == id),
            "photoTotal": total,
            "offset": offset,
            "photos": photos,
            "groups": data.groups,
            "scenes": data.scenes,
        }))
    }

    fn culling_queue(&self, args: &Value) -> Result<Value, String> {
        let id = req_str(args, "projectId")?;
        let limit = opt_usize(args, "limit", 50).min(1000);
        let engine = self.fresh_engine()?;
        let data = busy_retry(|| engine.get_project(id))?;
        let mut queue: Vec<_> = data
            .photos
            .iter()
            .filter(|p| decision_key(p.decision) == "toReview")
            .collect();
        queue.sort_by(|a, b| {
            let sa = a.assessment.as_ref().map(|x| x.score).unwrap_or(f32::MIN);
            let sb = b.assessment.as_ref().map(|x| x.score).unwrap_or(f32::MIN);
            sb.total_cmp(&sa)
        });
        let total = queue.len();
        let items: Vec<Value> = queue.iter().take(limit).map(|p| score_row(p)).collect();
        Ok(json!({ "projectId": id, "toReviewTotal": total, "queue": items }))
    }

    fn photo_scores(&self, args: &Value) -> Result<Value, String> {
        let id = req_str(args, "projectId")?;
        let wanted: Option<HashSet<String>> = args
            .get("photoIds")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
        let engine = self.fresh_engine()?;
        let data = busy_retry(|| engine.get_project(id))?;
        let rows: Vec<Value> = data
            .photos
            .iter()
            .filter(|p| wanted.as_ref().is_none_or(|w| w.contains(&p.id)))
            .take(1000)
            .map(score_row)
            .collect();
        Ok(json!({ "projectId": id, "scores": rows }))
    }

    fn analyze_folder(&self, args: &Value) -> Result<Value, String> {
        let folder = req_str(args, "folder")?;
        let root = self.check_folder_allowed(folder)?;
        let recursive = args.get("recursive").and_then(Value::as_bool).unwrap_or(true);
        let engine = self.job_engine()?;
        let project = busy_retry(|| engine.open_folder(&root, recursive))?;
        let mut settings = project.settings.clone();
        apply_settings_args(&mut settings, args)?;
        let already = engine.is_running(&project.id);
        if !already {
            match busy_retry(|| engine.start_analysis(&project.id, settings.clone())) {
                Ok(()) => {
                    self.started.lock().unwrap_or_else(|e| e.into_inner()).insert(project.id.clone());
                }
                Err(e) if e.contains("already running") => {}
                Err(e) => return Err(e),
            }
        }
        let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
        let mut finished = false;
        if wait {
            let secs = opt_usize(args, "waitSeconds", 600).min(3600) as u64;
            let deadline = std::time::Instant::now() + Duration::from_secs(secs);
            while engine.is_running(&project.id) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(250));
            }
            finished = !engine.is_running(&project.id);
        }
        // Counts from a fresh engine: the job engine's cache may lag the DB.
        let fresh = self.fresh_engine()?;
        let summary = busy_retry(|| fresh.list_projects())?
            .into_iter()
            .find(|p| p.id == project.id)
            .unwrap_or(project);
        Ok(json!({
            "project": strip_local_urls(serde_json::to_value(&summary).map_err(|e| e.to_string())?),
            "running": engine.is_running(&summary.id),
            "finished": finished,
            "precision": "standard",
        }))
    }

    fn set_marks(&self, args: &Value) -> Result<Value, String> {
        let id = req_str(args, "projectId")?;
        let photo_ids: Vec<String> = args
            .get("photoIds")
            .and_then(Value::as_array)
            .ok_or("photoIds (array of photo ids) is required")?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        if photo_ids.is_empty() || photo_ids.len() > 1000 {
            return Err("photoIds must contain 1..=1000 ids".into());
        }
        let mut patch = MarkPatch::default();
        if let Some(flag) = args.get("flag") {
            patch.flag = Some(serde_json::from_value(flag.clone()).map_err(|_| "flag must be none|pick|reject")?);
        }
        if let Some(rating) = args.get("rating") {
            let r = rating.as_u64().ok_or("rating must be an integer 0..=5")?;
            if r > 5 {
                return Err("rating must be 0..=5".into());
            }
            patch.rating = Some(r as u8);
        }
        if let Some(label) = args.get("label") {
            patch.label =
                Some(serde_json::from_value(label.clone()).map_err(|_| "label must be none|red|yellow|green|blue|purple")?);
        }
        if patch == MarkPatch::default() {
            return Err("nothing to set: pass flag, rating and/or label".into());
        }
        let engine = self.fresh_engine()?;
        let views = busy_retry(|| engine.set_marks(id, &photo_ids, patch))?;
        let rows: Vec<Value> = views.iter().map(score_row).collect();
        Ok(json!({ "projectId": id, "updated": rows }))
    }

    fn recompute(&self, args: &Value) -> Result<Value, String> {
        let id = req_str(args, "projectId")?;
        let engine = self.fresh_engine()?;
        let data = busy_retry(|| engine.get_project(id))?;
        let mut settings = data.project.settings.clone();
        apply_settings_args(&mut settings, args)?;
        let data = busy_retry(|| engine.recompute(id, settings.clone()))?;
        Ok(json!({
            "project": strip_local_urls(serde_json::to_value(&data.project).map_err(|e| e.to_string())?),
        }))
    }

    fn cancel_analysis(&self, args: &Value) -> Result<Value, String> {
        let id = req_str(args, "projectId")?;
        let engine = self.job_engine()?;
        let was_running = engine.is_running(id);
        engine.cancel_analysis(id);
        Ok(json!({ "projectId": id, "wasRunning": was_running, "cancelRequested": was_running }))
    }

    /// Canonicalise the requested folder (resolving `..` and symlinks) and
    /// check it against the canonicalised allowlist roots.
    fn check_folder_allowed(&self, folder: &str) -> Result<PathBuf, String> {
        if self.config.require_allowlist && self.config.allowed_roots.is_empty() {
            return Err(
                "analyze_folder is disabled in HTTP mode without an allowlist: \
                 restart with --allow-root <folder> or PELLI_MCP_ALLOWED_ROOTS"
                    .into(),
            );
        }
        let root = std::fs::canonicalize(folder).map_err(|_| format!("folder not found: {folder}"))?;
        if !root.is_dir() {
            return Err(format!("not a folder: {folder}"));
        }
        if !self.config.allowed_roots.is_empty()
            && !self.config.allowed_roots.iter().any(|allowed| root.starts_with(allowed))
        {
            return Err(format!(
                "folder is outside the allowed roots ({}): {}",
                self.config.allowed_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "),
                root.display()
            ));
        }
        Ok(root)
    }
}

/// Terminate the process without running atexit handlers or
/// destructors. Engine/ORT worker threads outlive individual tool
/// calls, and ORT's atexit teardown frees state they still use:
/// `std::process::exit` after an analysis segfaulted intermittently
/// (exit 139), while `_exit` (exit_group) stops all threads
/// atomically. Callers must flush stdout first — stdio replies are
/// written synchronously, HTTP responses have completed by the time
/// graceful shutdown returns.
pub fn exit_clean(code: i32) -> ! {
    unsafe { libc::_exit(code) }
}

/// Serve MCP over stdio (newline-delimited JSON-RPC). Logs go to stderr.
pub fn serve_stdio(server: &Arc<McpServer>) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) if msg.is_object() => server.handle(&msg),
            Ok(_) => Some(rpc_error(Value::Null, -32600, "invalid request: batches are not supported")),
            Err(_) => Some(rpc_error(Value::Null, -32700, "parse error")),
        };
        if let Some(reply) = reply {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

// -- helpers ---------------------------------------------------------------

pub const TOOL_NAMES: [&str; 9] = [
    "server_info",
    "list_projects",
    "get_project",
    "culling_queue",
    "photo_scores",
    "analyze_folder",
    "set_marks",
    "recompute",
    "cancel_analysis",
];

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| format!("{key} is required"))
}

fn opt_usize(args: &Value, key: &str, default: usize) -> usize {
    args.get(key).and_then(Value::as_u64).map(|v| v as usize).unwrap_or(default)
}

fn apply_settings_args(settings: &mut cull_engine::cull_types::CullSettings, args: &Value) -> Result<(), String> {
    if let Some(s) = args.get("sensitivity").and_then(Value::as_str) {
        settings.sensitivity = match s {
            "strict" => Sensitivity::Strict,
            "balanced" => Sensitivity::Balanced,
            "lenient" => Sensitivity::Lenient,
            _ => return Err("sensitivity must be strict|balanced|lenient".into()),
        };
    }
    if let Some(k) = args.get("keepPerGroup").and_then(Value::as_u64) {
        if !(1..=5).contains(&k) {
            return Err("keepPerGroup must be 1..=5".into());
        }
        settings.keep_per_group = k as u8;
    }
    Ok(())
}

fn decision_key(d: cull_engine::cull_types::FinalDecision) -> &'static str {
    use cull_engine::cull_types::FinalDecision::*;
    match d {
        Selected => "selected",
        ToReview => "toReview",
        Rejected => "rejected",
    }
}

fn score_row(p: &cull_engine::view::PhotoView) -> Value {
    json!({
        "id": p.id,
        "relPath": p.rel_path,
        "fileName": p.file_name,
        "status": serde_json::to_value(p.status).unwrap_or(Value::Null),
        "error": p.error,
        "decision": decision_key(p.decision),
        "score": p.assessment.as_ref().map(|a| a.score),
        "verdict": p.assessment.as_ref().map(|a| serde_json::to_value(a.verdict).unwrap_or(Value::Null)),
        "reasons": p.assessment.as_ref().map(|a| a.reasons.iter().map(|r| cull_engine::view::reason_key(*r)).collect::<Vec<_>>()).unwrap_or_default(),
        "breakdown": p.assessment.as_ref().map(|a| serde_json::to_value(&a.breakdown).unwrap_or(Value::Null)),
        "groupId": p.assessment.as_ref().and_then(|a| a.group_id),
        "groupRank": p.assessment.as_ref().map(|a| a.group_rank),
        "mark": serde_json::to_value(p.mark).unwrap_or(Value::Null),
        "capturedAt": p.captured_at,
        "width": p.width,
        "height": p.height,
    })
}

/// Remove local-path URLs (thumbnails, covers) from a serialised view.
fn strip_local_urls(mut v: Value) -> Value {
    match &mut v {
        Value::Object(map) => {
            map.remove("thumbUrl");
            map.remove("coverThumbUrl");
            for child in map.values_mut() {
                let taken = std::mem::take(child);
                *child = strip_local_urls(taken);
            }
        }
        Value::Array(items) => {
            for child in items.iter_mut() {
                let taken = std::mem::take(child);
                *child = strip_local_urls(taken);
            }
        }
        _ => {}
    }
    v
}

/// Retry a store operation while SQLite reports the database busy/locked
/// (the desktop app may hold the write lock). The store also sets a
/// `busy_timeout`, so this is the second line of defence.
fn busy_retry<T>(mut op: impl FnMut() -> cull_engine::Result<T>) -> Result<T, String> {
    let mut delay = Duration::from_millis(50);
    for attempt in 0..12 {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) => {
                let msg = e.to_string();
                let busy = msg.contains("database is locked") || msg.contains("database table is locked") || msg.contains("busy");
                if !busy || attempt == 11 {
                    return Err(msg);
                }
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(1000));
            }
        }
    }
    unreachable!()
}

fn tool_definitions() -> Vec<Value> {
    let project_id = || json!({ "type": "string", "description": "Project id from list_projects" });
    vec![
        json!({
            "name": "server_info",
            "description": "Server version, model capabilities, running analyses and the analyze_folder allowlist.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "list_projects",
            "description": "All culling projects in the local library with decision counts.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "get_project",
            "description": "One project with a page of photos (scores, verdicts, marks). Filter by decision: selected|toReview|rejected.",
            "inputSchema": { "type": "object", "properties": {
                "projectId": project_id(),
                "decision": { "type": "string", "enum": ["selected", "toReview", "rejected"] },
                "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 200 },
                "offset": { "type": "integer", "minimum": 0, "default": 0 }
            }, "required": ["projectId"] },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "culling_queue",
            "description": "Photos still to review, best score first: the queue a human or agent should decide next.",
            "inputSchema": { "type": "object", "properties": {
                "projectId": project_id(),
                "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50 }
            }, "required": ["projectId"] },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "photo_scores",
            "description": "Compact score rows (score, verdict, reasons, breakdown, mark) for a project or selected photo ids.",
            "inputSchema": { "type": "object", "properties": {
                "projectId": project_id(),
                "photoIds": { "type": "array", "items": { "type": "string" } }
            }, "required": ["projectId"] },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "analyze_folder",
            "description": "Open (or reopen) a folder as a project and start Standard-precision analysis. Folder must be under an allowed root when an allowlist is configured (always required over HTTP). wait=true blocks until the analysis finishes.",
            "inputSchema": { "type": "object", "properties": {
                "folder": { "type": "string", "description": "Absolute path of the photo folder" },
                "recursive": { "type": "boolean", "default": true },
                "sensitivity": { "type": "string", "enum": ["strict", "balanced", "lenient"] },
                "keepPerGroup": { "type": "integer", "minimum": 1, "maximum": 5 },
                "wait": { "type": "boolean", "default": false },
                "waitSeconds": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 600 }
            }, "required": ["folder"] }
        }),
        json!({
            "name": "set_marks",
            "description": "Set the photographer's mark on photos: flag (none|pick|reject), rating (0..=5), label (none|red|yellow|green|blue|purple). The flag wins over the AI verdict.",
            "inputSchema": { "type": "object", "properties": {
                "projectId": project_id(),
                "photoIds": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 1000 },
                "flag": { "type": "string", "enum": ["none", "pick", "reject"] },
                "rating": { "type": "integer", "minimum": 0, "maximum": 5 },
                "label": { "type": "string", "enum": ["none", "red", "yellow", "green", "blue", "purple"] }
            }, "required": ["projectId", "photoIds"] }
        }),
        json!({
            "name": "recompute",
            "description": "Re-run grouping/decisions from cached measures with new sensitivity/keepPerGroup (instant, no re-analysis).",
            "inputSchema": { "type": "object", "properties": {
                "projectId": project_id(),
                "sensitivity": { "type": "string", "enum": ["strict", "balanced", "lenient"] },
                "keepPerGroup": { "type": "integer", "minimum": 1, "maximum": 5 }
            }, "required": ["projectId"] }
        }),
        json!({
            "name": "cancel_analysis",
            "description": "Cancel a running analysis started through this MCP server.",
            "inputSchema": { "type": "object", "properties": { "projectId": project_id() }, "required": ["projectId"] }
        }),
    ]
}

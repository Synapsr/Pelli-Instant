//! Streamable-HTTP MCP transport: a separate axum router with exactly
//! one route, `POST /mcp`, behind bearer-token auth and a rate limit.
//! It shares nothing with the dev bridge (`serve`): no command dispatch,
//! no file serving, no CORS. Binds 127.0.0.1 only — remote reach is
//! Tailscale Funnel/Serve's job (see [`crate::funnel`]).
//!
//! Stateless: no `Mcp-Session-Id` is issued, `GET`/`DELETE /mcp` return
//! 405 (no server-initiated SSE stream), notifications return 202.

use crate::funnel::{expose, Exposure};
use crate::McpServer;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::Semaphore;

#[derive(Clone)]
struct HttpState {
    server: Arc<McpServer>,
    token: Arc<String>,
    limiter: Arc<Mutex<TokenBucket>>,
    concurrency: Arc<Semaphore>,
}

/// Simple global token bucket: 240 requests/minute sustained, burst 60.
/// One MCP client is the expected load; this only blunts abuse of a
/// funnel-exposed endpoint. Auth failures count too (checked after auth
/// would let token guessing run unthrottled, so the bucket is first).
struct TokenBucket {
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    fn new() -> Self {
        TokenBucket { tokens: 60.0, last: Instant::now() }
    }
    fn take(&mut self) -> bool {
        let now = Instant::now();
        let refill = now.duration_since(self.last).as_secs_f64() * (240.0 / 60.0);
        self.tokens = (self.tokens + refill).min(60.0);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Resolve the bearer token: `PELLI_MCP_TOKEN` from the environment
/// (never argv, where it would show in process listings), or a freshly
/// generated one printed once to stderr.
pub fn resolve_token() -> String {
    if let Ok(token) = std::env::var("PELLI_MCP_TOKEN") {
        let token = token.trim().to_string();
        if !token.is_empty() {
            eprintln!("MCP HTTP auth: bearer token from PELLI_MCP_TOKEN");
            return token;
        }
    }
    let token = generate_token();
    eprintln!("MCP HTTP auth: generated bearer token (set PELLI_MCP_TOKEN to choose your own):");
    eprintln!("  PELLI_MCP_TOKEN={token}");
    token
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    // OS randomness without a new dependency.
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| {
            use std::io::Read;
            f.read_exact(&mut bytes)
        })
        .is_ok();
    if !filled {
        // Fallback (non-Unix): time + pid through a xorshift. Weaker, but
        // still unguessable enough for a localhost+funnel endpoint; the
        // env var is the recommended path there.
        let mut state = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0))
            ^ ((std::process::id() as u64) << 32)
            ^ 0x9e37_79b9_7f4a_7c15;
        for b in bytes.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *b = (state >> 32) as u8;
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time comparison (length difference folded in, no early exit).
fn token_matches(presented: &str, expected: &str) -> bool {
    let (a, b) = (presented.as_bytes(), expected.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u32;
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= (x ^ y) as u32;
    }
    diff == 0
}

async fn guard(State(state): State<HttpState>, req: Request, next: Next) -> Response {
    {
        let mut bucket = state.limiter.lock().unwrap_or_else(|e| e.into_inner());
        if !bucket.take() {
            return (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": "rate limited" }))).into_response();
        }
    }
    let presented = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .unwrap_or("");
    if !token_matches(presented, &state.token) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({ "error": "unauthorized: send Authorization: Bearer <PELLI_MCP_TOKEN>" })),
        )
            .into_response();
    }
    next.run(req).await
}

async fn mcp_post(State(state): State<HttpState>, body: axum::body::Bytes) -> Response {
    let Ok(_permit) = state.concurrency.clone().try_acquire_owned() else {
        return (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": "too many concurrent requests" }))).into_response();
    };
    let msg: Value = match serde_json::from_slice::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        Ok(_) => {
            return Json(crate::rpc_error(Value::Null, -32600, "invalid request: batches are not supported"))
                .into_response()
        }
        Err(_) => return Json(crate::rpc_error(Value::Null, -32700, "parse error")).into_response(),
    };
    // Tool calls block (analysis waits, fresh engine opens): keep them
    // off the async runtime threads.
    let server = state.server.clone();
    match tokio::task::spawn_blocking(move || server.handle(&msg)).await {
        Ok(Some(reply)) => Json(reply).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(crate::rpc_error(Value::Null, -32603, &format!("internal error: {e}"))),
        )
            .into_response(),
    }
}

async fn method_not_allowed() -> Response {
    // No server-initiated stream (GET) and no sessions to delete (DELETE).
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

/// Serve HTTP MCP on 127.0.0.1:`port` until Ctrl-C, exposing through
/// Tailscale first when asked and tearing that mapping down on exit.
pub fn serve_http(server: Arc<McpServer>, port: u16, exposure: Exposure) {
    let token = resolve_token();
    let state = HttpState {
        server,
        token: Arc::new(token),
        limiter: Arc::new(Mutex::new(TokenBucket::new())),
        concurrency: Arc::new(Semaphore::new(8)),
    };
    let app = Router::new()
        .route("/mcp", post(mcp_post).get(method_not_allowed).delete(method_not_allowed))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state);

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("cannot bind 127.0.0.1:{port}: {e}");
                std::process::exit(1);
            }
        };
        eprintln!("Pelli Instant MCP (HTTP) on http://127.0.0.1:{port}/mcp");
        // Exposure after bind, so Funnel never points at a dead port.
        let handle = expose(exposure, port);
        let shutdown = async {
            let _ = tokio::signal::ctrl_c().await;
            eprintln!("shutting down…");
        };
        let result = axum::serve(listener, app).with_graceful_shutdown(shutdown).await;
        handle.teardown();
        if let Err(e) = result {
            eprintln!("MCP HTTP server error: {e}");
            std::process::exit(1);
        }
        // Engine/ORT worker threads race atexit teardown (see
        // crate::exit_clean): leave via _exit, not process::exit.
        crate::exit_clean(0);
    });
}

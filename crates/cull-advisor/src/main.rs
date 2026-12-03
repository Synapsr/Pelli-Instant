//! `pelli-advisor`: runs the local photo advisor's vision model for the
//! engine (protocol in `lib.rs`). One model, one image at a time, llama.cpp
//! on the GPU (Metal on a Mac, Vulkan on Windows), on the processor when
//! there is no usable GPU.

use base64::Engine as _;
use cull_advisor::{ChatRequest, Device, DeviceKind, Event, Image, Request, Role, RunRequest, Timings, MEDIA_MARKER};
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::session::{LlamaStateSeqFlags, SeqState};
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::mtmd::{MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputText};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::data::LlamaTokenData;
use llama_cpp_2::token::data_array::LlamaTokenDataArray;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::{list_llama_ggml_backend_devices, LlamaBackendDeviceType};
use std::ffi::CString;
use std::io::{BufRead, Write};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

/// Tokens decoded at once (prompt and image).
const N_BATCH: u32 = 1024;
/// A progress event every this many tokens written.
const PROGRESS_EVERY: u32 = 8;
/// No run is ever cancelled: ids start at 1.
const NOT_CANCELLED: u64 = 0;
/// GPU memory kept free beyond the model's layers when fitting them: the
/// vision encoder (0.4 GB) and the compute buffers of a 0.5 MP image.
const GPU_MARGIN: usize = 1_536 * 1024 * 1024;

struct Args {
    model: String,
    mmproj: String,
    n_ctx: u32,
    threads: i32,
    devices: bool,
    /// Never the GPU (the engine's fallback when a graphics driver fails).
    cpu: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args =
        Args { model: String::new(), mmproj: String::new(), n_ctx: 4096, threads: 4, devices: false, cpu: false };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--model" => args.model = value()?,
            "--mmproj" => args.mmproj = value()?,
            "--ctx" => args.n_ctx = value()?.parse().map_err(|e| format!("--ctx: {e}"))?,
            "--threads" => args.threads = value()?.parse().map_err(|e| format!("--threads: {e}"))?,
            "--version" => {
                println!("pelli-advisor {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--devices" => args.devices = true,
            "--cpu" => args.cpu = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if !args.devices && (args.model.is_empty() || args.mmproj.is_empty()) {
        return Err("usage: pelli-advisor --model <model.gguf> --mmproj <projector.gguf> [--ctx 4096] [--threads 4] [--cpu]\n       pelli-advisor --devices".into());
    }
    Ok(args)
}

/// Standard output carries the protocol only, one event per line.
fn send(event: &Event) {
    let mut out = std::io::stdout().lock();
    if let Ok(line) = serde_json::to_string(event) {
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if args.devices {
        match devices() {
            Ok(list) => println!("{}", serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if let Err(message) = run(args) {
        send(&Event::Failed { id: None, message });
        std::process::exit(1);
    }
}

fn kind_of(t: LlamaBackendDeviceType) -> DeviceKind {
    match t {
        LlamaBackendDeviceType::Gpu => DeviceKind::Gpu,
        LlamaBackendDeviceType::IntegratedGpu => DeviceKind::IntegratedGpu,
        LlamaBackendDeviceType::Cpu => DeviceKind::Cpu,
        LlamaBackendDeviceType::Accelerator => DeviceKind::Accelerator,
        LlamaBackendDeviceType::Unknown => DeviceKind::Other,
    }
}

/// What can run the model here (`--devices`): GPUs with their memory, and
/// the processor. The engine says from it whether the computer suits the
/// advisor, before its download.
fn devices() -> Result<Vec<Device>, String> {
    let mut backend = LlamaBackend::init().map_err(|e| format!("llama.cpp: {e}"))?;
    backend.void_logs();
    Ok(list_llama_ggml_backend_devices()
        .into_iter()
        .map(|d| Device {
            name: d.name.trim().to_string(),
            // Windows pads the processor's name with spaces.
            description: d.description.trim().to_string(),
            kind: kind_of(d.device_type),
            memory_total: d.memory_total as u64,
            memory_free: d.memory_free as u64,
        })
        .collect())
}

/// The device the model runs on, for the engine's log and its speed notes.
fn device_used(gpu: bool) -> String {
    let all = list_llama_ggml_backend_devices();
    let pick = |t| all.iter().find(|d| d.device_type == t).map(|d| d.description.trim().to_string());
    let name = if gpu {
        pick(LlamaBackendDeviceType::Gpu).or_else(|| pick(LlamaBackendDeviceType::IntegratedGpu))
    } else {
        None
    };
    name.or_else(|| pick(LlamaBackendDeviceType::Cpu)).unwrap_or_else(|| "CPU".into())
}

fn context_params(args: &Args) -> LlamaContextParams {
    LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(args.n_ctx))
        .with_n_batch(N_BATCH)
        .with_n_ubatch(512)
        .with_n_seq_max(1)
        .with_n_threads(args.threads)
        .with_n_threads_batch(args.threads)
}

/// The model, on the GPU as far as its free memory allows (every layer on a
/// Mac or a large graphics card, some of them on a small one), else on the
/// processor. `true` when some layers are on a GPU.
fn load_model(backend: &LlamaBackend, args: &Args) -> Result<(LlamaModel, bool), String> {
    let path = CString::new(args.model.as_str()).map_err(|e| e.to_string())?;
    let mut params = Box::pin(LlamaModelParams::default());
    let mut cparams = context_params(args);
    let mut margins = vec![GPU_MARGIN; llama_cpp_2::max_devices().max(1)];
    // 4: llama.cpp's GGML_LOG_LEVEL_ERROR (a C enum: signed on Windows, unsigned elsewhere).
    if !args.cpu && params.as_mut().fit_params(&path, &mut cparams, &mut margins, args.n_ctx, 4).is_ok() {
        match LlamaModel::load_from_file(backend, &args.model, &params) {
            Ok(m) => return Ok((m, params.n_gpu_layers() != 0)),
            Err(e) => eprintln!("pelli-advisor: on the GPU: {e}; on the processor instead"),
        }
    }
    let cpu = LlamaModelParams::default().with_n_gpu_layers(0);
    let model =
        LlamaModel::load_from_file(backend, &args.model, &cpu).map_err(|e| format!("cannot load the model: {e}"))?;
    Ok((model, false))
}

/// The system part of the prompt, kept evaluated between runs, and the rest
/// of a run. The chat format of Qwen3.5 (ChatML) with its reasoning turned
/// off: an empty think block opens the answer.
fn prompt_parts(system: &str, user: &str) -> (String, String) {
    (
        format!("<|im_start|>system\n{system}<|im_end|>\n<|im_start|>user\n"),
        format!("{user}<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"),
    )
}

fn run(args: Args) -> Result<(), String> {
    let started = Instant::now();
    let mut backend = LlamaBackend::init().map_err(|e| format!("llama.cpp: {e}"))?;
    backend.void_logs();
    let (model, gpu) = load_model(&backend, &args)?;
    let mut ctx =
        model.new_context(&backend, context_params(&args)).map_err(|e| format!("cannot create the context: {e}"))?;
    let projector = |use_gpu| {
        let params = MtmdContextParams { use_gpu, print_timings: false, n_threads: args.threads, ..Default::default() };
        MtmdContext::init_from_file(&args.mmproj, &model, &params)
    };
    let mut mtmd = match projector(gpu) {
        Ok(m) => m,
        Err(_) if gpu => projector(false).map_err(|e| format!("cannot load the vision projector: {e}"))?,
        Err(e) => return Err(format!("cannot load the vision projector: {e}")),
    };
    if !mtmd.support_vision() {
        return Err("the projector has no vision encoder".into());
    }
    send(&Event::Ready { load_ms: started.elapsed().as_millis() as u64, n_ctx: ctx.n_ctx(), device: device_used(gpu) });

    // Requests arrive on their own thread, so that a cancel reaches a run
    // under way; the standard input closing ends the helper.
    let cancelled = Arc::new(AtomicU64::new(NOT_CANCELLED));
    let (tx, rx) = mpsc::channel::<Job>();
    {
        let cancelled = cancelled.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Request>(&line) {
                    Ok(Request::Run(r)) => {
                        if tx.send(Job::Run(r)).is_err() {
                            break;
                        }
                    }
                    Ok(Request::Chat(r)) => {
                        if tx.send(Job::Chat(r)).is_err() {
                            break;
                        }
                    }
                    Ok(Request::Cancel { id }) => cancelled.store(id, Ordering::SeqCst),
                    Err(e) => send(&Event::Failed { id: None, message: format!("bad request: {e}") }),
                }
            }
            // Closing the channel ends the main loop below.
        });
    }

    let mut prefix: Option<Prefix> = None;
    let mut conversation: Option<Conversation> = None;
    while let Ok(job) = rx.recv() {
        let id = job.id();
        if cancelled.load(Ordering::SeqCst) == id {
            send(&Event::Cancelled { id });
            continue;
        }
        send(&Event::Started { id });
        let result = match &job {
            Job::Run(req) => {
                // A comment starts from the system prompt: the conversation
                // in the context is gone.
                conversation = None;
                comment(&model, &mut ctx, &mut mtmd, &mut prefix, req, &cancelled)
            }
            Job::Chat(req) => chat(&model, &mut ctx, &mut mtmd, &mut prefix, &mut conversation, req, &cancelled),
        };
        match result {
            Ok(Some((text, timings))) => send(&Event::Done { id, text, timings }),
            Ok(None) => {
                conversation = None;
                send(&Event::Cancelled { id })
            }
            Err(message) => {
                // The context may be half-written: start the next run clean.
                prefix = None;
                conversation = None;
                ctx.clear_kv_cache();
                send(&Event::Failed { id: Some(id), message });
            }
        }
    }
    Ok(())
}

/// What the helper is asked to do, one at a time.
enum Job {
    Run(RunRequest),
    Chat(ChatRequest),
}

impl Job {
    fn id(&self) -> u64 {
        match self {
            Job::Run(r) => r.id,
            Job::Chat(r) => r.id,
        }
    }
}

/// The conversation whose turns are in the context, closed after the last
/// answer: the next message of the same one reads only its new turns.
struct Conversation {
    key: String,
    turns: usize,
    n_past: i32,
}

/// The context emptied down to the system prompt (restored from the last
/// run when it is the same): its length, and how much of it was restored.
fn system_prefix(
    model: &LlamaModel,
    ctx: &mut LlamaContext,
    prefix: &mut Option<Prefix>,
    system: &str,
) -> Result<(i32, u32), String> {
    ctx.clear_kv_cache();
    if let Some(p) = prefix.as_ref().filter(|p| p.system == system) {
        if ctx.state_seq_set(&p.state, 0).is_ok() {
            return Ok((p.n_past, p.n_past as u32));
        }
        ctx.clear_kv_cache();
    }
    *prefix = None;
    let (system_text, _) = prompt_parts(system, "");
    let vocab = model.vocab();
    let tokens = vocab.tokenize(system_text.as_bytes(), vocab.should_add_bos(), true);
    let n_past = decode_tokens(ctx, &tokens, 0, false)?;
    let state = ctx.state_seq_get(0, LlamaStateSeqFlags::empty()).map_err(|e| format!("state: {e:?}"))?;
    *prefix = Some(Prefix { system: system.to_string(), state, n_past });
    Ok((n_past, 0))
}

fn bitmap(mtmd: &MtmdContext, image: &Image) -> Result<MtmdBitmap, String> {
    match image {
        Image::Rgb { width, height, rgb } => {
            let data = base64::engine::general_purpose::STANDARD.decode(rgb).map_err(|e| format!("image: {e}"))?;
            MtmdBitmap::from_image_data(*width, *height, &data).map_err(|e| format!("image: {e:?}"))
        }
        Image::Path { path } => MtmdBitmap::from_file(mtmd, path, false).map_err(|e| format!("image {path}: {e:?}")),
    }
}

/// The text of `pending` up to its last whole UTF-8 character, taken out.
fn whole_chars(pending: &mut Vec<u8>) -> Option<String> {
    let valid = match std::str::from_utf8(pending) {
        Ok(s) => s.len(),
        Err(e) => e.valid_up_to(),
    };
    if valid == 0 {
        return None;
    }
    let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
    pending.drain(..valid);
    Some(text)
}

/// The next answer of a conversation about a photo (free text, streamed):
/// `None` when it was cancelled. The context keeps the conversation, closed
/// after the answer, for its next message.
fn chat(
    model: &LlamaModel,
    ctx: &mut LlamaContext,
    mtmd: &mut MtmdContext,
    prefix: &mut Option<Prefix>,
    conversation: &mut Option<Conversation>,
    req: &ChatRequest,
    cancelled: &AtomicU64,
) -> Result<Option<(String, Timings)>, String> {
    let started = Instant::now();
    let is_cancelled = || cancelled.load(Ordering::SeqCst) == req.id;
    let first = req.turns.first().ok_or("an empty conversation")?;
    if first.role != Role::User || !first.text.contains(MEDIA_MARKER) {
        return Err(format!("the first turn is the photographer's, with {MEDIA_MARKER}"));
    }
    if req.turns.last().map(|t| t.role) != Some(Role::User) {
        return Err("the last turn is the photographer's".into());
    }
    let vocab = model.vocab();
    // Its beginning is in the context already: only the new turns are read.
    let resume = conversation.take().filter(|c| c.key == req.conversation && c.turns >= 1 && c.turns < req.turns.len());
    let (mut n_past, cached_tokens, from) = match resume {
        Some(c) => (c.n_past, c.n_past as u32, c.turns),
        None => {
            let (n, cached) = system_prefix(model, ctx, prefix, &req.system)?;
            if is_cancelled() {
                return Ok(None);
            }
            let bitmap = bitmap(mtmd, &req.image)?;
            let text = format!("{}<|im_end|>\n", first.text);
            let chunks = mtmd
                .tokenize(MtmdInputText { text, add_special: false, parse_special: true }, &[&bitmap])
                .map_err(|e| format!("tokenize: {e:?}"))?;
            let n = chunks.eval_chunks(mtmd, ctx, n, 0, N_BATCH as i32, false).map_err(|e| format!("image: {e:?}"))?;
            (n, cached, 1)
        }
    };
    let mut text = String::new();
    for t in &req.turns[from..] {
        let role = if t.role == Role::User { "user" } else { "assistant" };
        text.push_str(&format!("<|im_start|>{role}\n{}<|im_end|>\n", t.text));
    }
    text.push_str("<|im_start|>assistant\n<think>\n\n</think>\n\n");
    let tokens = vocab.tokenize(text.as_bytes(), false, true);
    let s = &req.sampling;
    if n_past as u32 + tokens.len() as u32 + s.max_tokens + 8 > ctx.n_ctx() {
        return Err("the conversation is too long".into());
    }
    let prompt_tokens = n_past as u32 + tokens.len() as u32;
    n_past = decode_tokens(ctx, &tokens, n_past, true)?;
    let prompt_ms = started.elapsed().as_millis() as u64;
    if is_cancelled() {
        return Ok(None);
    }
    send(&Event::Writing { id: req.id, prompt_ms });

    let mut chain = LlamaSampler::chain_simple([
        LlamaSampler::penalties(model.n_vocab(), 64, 1.05, 0.0, 0.0),
        LlamaSampler::top_k(s.top_k),
        LlamaSampler::top_p(s.top_p, 1),
        LlamaSampler::min_p(s.min_p, 1),
        LlamaSampler::temp(s.temperature),
        LlamaSampler::dist(s.seed),
    ]);
    let generating = Instant::now();
    let mut answer = String::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut batch = LlamaBatch::new(1, 1);
    let mut output_tokens = 0u32;
    while output_tokens < s.max_tokens {
        if is_cancelled() {
            return Ok(None);
        }
        let logits = ctx.get_logits_ith(-1);
        let mut all = LlamaTokenDataArray::new(
            logits.iter().enumerate().map(|(i, &l)| LlamaTokenData::new(LlamaToken::new(i as i32), l, 0.0)).collect(),
            false,
        );
        all.apply_sampler(&mut chain);
        let token = all.selected_token().ok_or("no token selected")?;
        chain.accept(token);
        if vocab.is_eog(token) {
            break;
        }
        vocab.token_to_piece_into(token, &mut pending, false, None);
        output_tokens += 1;
        if let Some(piece) = whole_chars(&mut pending) {
            answer.push_str(&piece);
            send(&Event::Delta { id: req.id, text: piece });
        }
        batch.clear();
        batch.add(token, n_past, &[0], true).map_err(|e| e.to_string())?;
        n_past += 1;
        ctx.decode(&mut batch).map_err(|e| format!("decode: {e}"))?;
    }
    // The answer closed, as the next message expects it.
    let close = vocab.tokenize(b"<|im_end|>\n", false, true);
    n_past = decode_tokens(ctx, &close, n_past, false)?;
    *conversation = Some(Conversation { key: req.conversation.clone(), turns: req.turns.len() + 1, n_past });
    Ok(Some((
        answer.trim().to_string(),
        Timings {
            prompt_ms,
            generate_ms: generating.elapsed().as_millis() as u64,
            prompt_tokens,
            cached_tokens,
            output_tokens,
        },
    )))
}

/// The evaluated system prompt, as a saved state of the sequence.
struct Prefix {
    system: String,
    state: SeqState,
    n_past: i32,
}

/// Decode `tokens` from position `n_past`, in batches.
fn decode_tokens(
    ctx: &mut LlamaContext,
    tokens: &[LlamaToken],
    mut n_past: i32,
    logits_last: bool,
) -> Result<i32, String> {
    let mut batch = LlamaBatch::new(N_BATCH as usize, 1);
    for (c, chunk) in tokens.chunks(N_BATCH as usize).enumerate() {
        batch.clear();
        let last_chunk = (c + 1) * N_BATCH as usize >= tokens.len();
        for (i, t) in chunk.iter().enumerate() {
            let logits = logits_last && last_chunk && i == chunk.len() - 1;
            batch.add(*t, n_past, &[0], logits).map_err(|e| e.to_string())?;
            n_past += 1;
        }
        ctx.decode(&mut batch).map_err(|e| format!("decode: {e}"))?;
    }
    Ok(n_past)
}

/// One run: `None` when it was cancelled.
fn comment(
    model: &LlamaModel,
    ctx: &mut LlamaContext,
    mtmd: &mut MtmdContext,
    prefix: &mut Option<Prefix>,
    req: &RunRequest,
    cancelled: &AtomicU64,
) -> Result<Option<(String, Timings)>, String> {
    let started = Instant::now();
    let is_cancelled = || cancelled.load(Ordering::SeqCst) == req.id;
    if !req.user.contains(MEDIA_MARKER) {
        return Err(format!("the user text has no {MEDIA_MARKER}"));
    }
    let (_, rest) = prompt_parts(&req.system, &req.user);
    let (mut n_past, cached_tokens) = system_prefix(model, ctx, prefix, &req.system)?;
    if is_cancelled() {
        return Ok(None);
    }

    // The image and the rest of the prompt.
    let bitmap = bitmap(mtmd, &req.image)?;
    let chunks = mtmd
        .tokenize(MtmdInputText { text: rest, add_special: false, parse_special: true }, &[&bitmap])
        .map_err(|e| format!("tokenize: {e:?}"))?;
    let prompt_tokens = n_past as u32 + chunks.total_tokens() as u32;
    n_past = chunks
        .eval_chunks(mtmd, ctx, n_past, 0, N_BATCH as i32, true)
        .map_err(|e| format!("image and prompt: {e:?}"))?;
    let prompt_ms = started.elapsed().as_millis() as u64;
    if is_cancelled() {
        return Ok(None);
    }
    send(&Event::Writing { id: req.id, prompt_ms });

    // The answer, constrained to the schema.
    let schema = serde_json::to_string(&req.schema).map_err(|e| e.to_string())?;
    let gbnf = llama_cpp_2::json_schema_to_grammar(&schema).map_err(|e| format!("schema: {e}"))?;
    let mut grammar = LlamaSampler::grammar(model, &gbnf, "root").map_err(|e| format!("grammar: {e:?}"))?;
    let s = &req.sampling;
    let mut chain = LlamaSampler::chain_simple([
        LlamaSampler::top_k(s.top_k),
        LlamaSampler::top_p(s.top_p, 1),
        LlamaSampler::min_p(s.min_p, 1),
        LlamaSampler::temp(s.temperature),
        LlamaSampler::dist(s.seed),
    ]);
    let vocab = model.vocab();
    let generating = Instant::now();
    let mut bytes: Vec<u8> = Vec::with_capacity(2048);
    let mut batch = LlamaBatch::new(1, 1);
    let mut output_tokens = 0u32;
    while output_tokens < s.max_tokens {
        if is_cancelled() {
            return Ok(None);
        }
        let token = sample(ctx, &mut chain, &mut grammar)?;
        if vocab.is_eog(token) {
            break;
        }
        vocab.token_to_piece_into(token, &mut bytes, false, None);
        output_tokens += 1;
        if output_tokens.is_multiple_of(PROGRESS_EVERY) {
            send(&Event::Progress { id: req.id, tokens: output_tokens });
        }
        batch.clear();
        batch.add(token, n_past, &[0], true).map_err(|e| e.to_string())?;
        n_past += 1;
        if n_past as u32 >= ctx.n_ctx() {
            return Err("the answer does not fit in the context".into());
        }
        ctx.decode(&mut batch).map_err(|e| format!("decode: {e}"))?;
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok(Some((
        text,
        Timings {
            prompt_ms,
            generate_ms: generating.elapsed().as_millis() as u64,
            prompt_tokens,
            cached_tokens,
            output_tokens,
        },
    )))
}

/// The next token. The grammar is checked on the token the samplers pick
/// first, and applied to the whole vocabulary (about 250,000 tokens, slow)
/// only when that token breaks it, as llama.cpp's own server does.
fn sample(ctx: &LlamaContext, chain: &mut LlamaSampler, grammar: &mut LlamaSampler) -> Result<LlamaToken, String> {
    let logits = ctx.get_logits_ith(-1);
    let candidates = || -> LlamaTokenDataArray {
        LlamaTokenDataArray::new(
            logits.iter().enumerate().map(|(i, &l)| LlamaTokenData::new(LlamaToken::new(i as i32), l, 0.0)).collect(),
            false,
        )
    };
    let mut all = candidates();
    all.apply_sampler(chain);
    let picked = all.selected_token().ok_or("no token selected")?;
    let mut single = LlamaTokenDataArray::new(vec![LlamaTokenData::new(picked, 1.0, 0.0)], false);
    single.apply_sampler(grammar);
    let token = if single.data[0].logit().is_finite() {
        picked
    } else {
        let mut all = candidates();
        all.apply_sampler(grammar);
        all.apply_sampler(chain);
        all.selected_token().ok_or("no token allowed by the schema")?
    };
    grammar.accept(token);
    chain.accept(token);
    Ok(token)
}

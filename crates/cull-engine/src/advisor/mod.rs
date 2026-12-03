//! The **local advisor**, part of Pelli Instant Plus: a vision model on this
//! computer comments the photo on screen, frank and kind, like a colleague
//! reviewing the shoot. At most two strengths and two issues, each tied to
//! a visible detail. It never changes the engine's verdict, and the photo
//! never leaves the computer.
//!
//! - **The model** (Qwen3.5-4B and its vision encoder, ~3.4 GB, the
//!   `advisor` pack of [`crate::modelpack`]) runs in the `pelli-advisor`
//!   helper ([`helper`], `crates/cull-advisor`): llama.cpp on the GPU (Metal
//!   on a Mac), in its own process so that its memory (~4 GB) never takes
//!   the app down and is freed when the advisor rests.
//! - **What it is told** ([`prompt`], [`facts`]): its rules in the app's
//!   language, the photo (about 0.5 MP) and the engine's measures as facts
//!   it must not contradict.
//! - **What it says** ([`clean`]): two short lists, constrained by a JSON
//!   schema, then tidied; asked again once when the answer is in the wrong
//!   language or leaves a rejected photo without any issue.
//! - **When**: [`Engine::advise`] comments the photo on screen first, then
//!   the next ones the photographer will see, while the current comment is
//!   read. The model stays loaded while photos come, and stops 5 minutes
//!   after the last one. A photo the photographer left before its comment
//!   came is cancelled, unless it is one of the next.
//! - **Kept**: every comment is stored in the library with the facts, the
//!   model, the rules and the language it was written from: coming back to a
//!   photo shows it at once, and it is written again only when one of them
//!   changes (another sensitivity, an analysis in another precision).
//! - **This computer** ([`fit`]): before the download, the app says whether
//!   it suits (memory, what runs the model, estimated time a photo); the
//!   preparation of the pack measures the real time.
//! - **Windows**: two builds of the helper, Vulkan (the graphics card) and
//!   the processor's (`pelli-advisor-cpu.exe`, for a computer without
//!   Vulkan, where the first cannot start). The model goes on the GPU as far
//!   as its memory allows. When a graphics driver fails (the helper does not
//!   start or crashes on the GPU), the advisor goes on on the processor, and
//!   stays there for this version of the app.

mod clean;
mod facts;
pub mod fit;
mod helper;
mod prompt;

pub use clean::Advice;
pub use fit::{AdvisorFit, FitReason, FitVerdict};

use crate::modelpack::{ModelPack, PackId};
use crate::{Engine, EngineError, Result};
use base64::Engine as _;
use cull_advisor::{ChatRequest, Device, Event, Image, Request, Role, RunRequest, Turn};
use cull_types::{FileKind, PhotoAsset, Verdict};
use helper::{Helper, Line, Mode};
use parking_lot::{Condvar, Mutex};
use serde::Serialize;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

/// The helper stops after this long without a photo to comment.
const IDLE: Duration = Duration::from_secs(300);
/// Tokens of a usual answer (about 80): the progress of the writing.
const EXPECTED_TOKENS: f32 = 90.0;
/// Pixels of the image the model reads: on the bake-off photos, 0.5 MP said
/// the same as 1.6 MP, three times faster.
const IMAGE_PIXELS: f32 = 500_000.0;
/// A conversation shows the photo finer: one photo, read once, then kept.
const CHAT_PIXELS: f32 = 1_000_000.0;
/// Messages of a conversation kept for the model (the latest), beyond its
/// first comment.
const CHAT_MESSAGES: usize = 8;
/// Photos commented ahead of the one on screen.
const AHEAD: usize = 2;
/// Loading the model (the first time after a restart reads 3.4 GB).
const START_TIMEOUT: Duration = Duration::from_secs(180);
/// A comment taking longer restarts the helper.
const RUN_TIMEOUT: Duration = Duration::from_secs(180);
/// kv key: seconds a photo measured on this computer (smoothed).
const SECONDS_KEY: &str = "advisor.seconds";
/// kv key: the app version with which the GPU failed here: the advisor runs
/// on the processor until the next version.
const CPU_KEY: &str = "advisor.cpu";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where the comment of a photo stands (contract `AdviceState`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum AdviceState {
    /// Another photo is being commented first.
    Queued,
    /// The advisor starts: the model loads (a few seconds).
    Loading,
    /// The photo and its measures are being read.
    Reading,
    /// The comment is being written; `progress` from 0 to 1, estimated.
    Writing {
        progress: f32,
    },
    /// `seconds`: how long it took, `null` when it was kept from earlier.
    Done {
        advice: Advice,
        seconds: Option<f32>,
    },
    Failed {
        code: String,
        message: String,
    },
}

/// A message of a conversation about a photo (contract `ChatMessage`).
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    /// `user` (the photographer) or `assistant` (the advisor).
    pub role: String,
    pub text: String,
}

/// Where the advisor's answer in a conversation stands (contract
/// `ChatState`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ChatState {
    /// The advisor reads the message (the photo first, the first time).
    Thinking,
    /// The answer so far.
    Writing {
        text: String,
    },
    Done {
        text: String,
        seconds: f32,
    },
    Failed {
        code: String,
        message: String,
    },
}

/// The advisor as the settings show it (contract `AdvisorStatus`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvisorStatus {
    pub pack: ModelPack,
    pub fit: AdvisorFit,
    /// The language the comments are written in (the app's).
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Job {
    project_id: String,
    photo_id: String,
    /// 1 for the second try of an answer that was not right.
    attempt: u32,
}

#[derive(Default)]
struct Queue {
    /// Photos to comment, the one on screen first.
    wanted: VecDeque<Job>,
    /// The comment under way and its last state.
    running: Option<(Job, AdviceState)>,
    /// Still wanted by the latest [`Engine::advise`].
    running_wanted: bool,
    /// Stop the helper now (the pack is removed).
    stop_helper: bool,
    shutdown: bool,
    /// The next answer of a conversation: before any comment.
    chat: Option<ChatJob>,
    /// Stop the answer under way.
    chat_cancel: bool,
}

#[derive(Debug, Clone)]
struct ChatJob {
    project_id: String,
    photo_id: String,
    messages: Vec<ChatMessage>,
}

/// The advisor's queue and its worker, owned by the [`Engine`].
pub(crate) struct Advisor {
    queue: Mutex<Queue>,
    wake: Condvar,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    run_id: AtomicU64,
    /// What can run the model here, asked of the helper once (a PC's
    /// graphics card); `None` when no build of it answers.
    devices: OnceLock<Option<Vec<Device>>>,
    /// The GPU failed in this session: the processor runs the model.
    cpu_only: AtomicBool,
}

impl Advisor {
    pub(crate) fn new() -> Advisor {
        Advisor {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            worker: Mutex::new(None),
            run_id: AtomicU64::new(1),
            devices: OnceLock::new(),
            cpu_only: AtomicBool::new(false),
        }
    }
}

impl Drop for Advisor {
    fn drop(&mut self) {
        self.queue.lock().shutdown = true;
        self.wake.notify_all();
    }
}

/// What the advisor is given for a photo.
struct Input {
    facts: String,
    verdict: Verdict,
    language: &'static str,
    /// Changes with anything the comment depends on.
    key: String,
    asset: PhotoAsset,
}

impl Engine {
    /// The advisor's pack, whether this computer suits it, and the language
    /// of its comments.
    pub fn advisor_status(&self) -> AdvisorStatus {
        AdvisorStatus {
            pack: self.pack_view(PackId::Advisor),
            fit: fit::fit(self.advisor_devices().as_deref(), self.measured_seconds()),
            language: prompt::comment_language(&self.settings.read().language).to_string(),
        }
    }

    fn advisor_allowed(&self) -> bool {
        self.plus_active() || crate::modelpack::debug_base_url().is_some()
    }

    /// Comment `photo_id`, then the first of `upcoming` (the next photos in
    /// the photographer's order) ahead of time. Answers at once: the comment
    /// kept from earlier (`done`), or where it stands; the rest comes as
    /// `advice` events. Replaces what an earlier call asked for: a comment
    /// under way for a photo no longer asked for is cancelled. Errors:
    /// `plusRequired`, `advisorUnavailable` (the pack is not ready).
    pub fn advise(self: &Arc<Self>, project_id: &str, photo_id: &str, upcoming: &[String]) -> Result<AdviceState> {
        if !self.advisor_allowed() {
            return Err(EngineError::PlusRequired);
        }
        if !self.advisor_pack.is_ready() {
            return Err(EngineError::Remote {
                code: "advisorUnavailable".into(),
                message: "the advisor pack is not installed".into(),
            });
        }
        if let Some(done) = self.kept_advice(project_id, photo_id)? {
            self.queue_advice(project_id, &[], upcoming);
            return Ok(done);
        }
        Ok(self.queue_advice(project_id, &[photo_id.to_string()], upcoming))
    }

    /// The photos to comment now: `first` (when not kept already) then up to
    /// [`AHEAD`] of `upcoming` not commented yet. The state of `first`.
    fn queue_advice(self: &Arc<Self>, project_id: &str, first: &[String], upcoming: &[String]) -> AdviceState {
        let ahead = upcoming
            .iter()
            .filter(|id| !first.contains(id))
            .filter(|id| self.kept_advice(project_id, id).ok().flatten().is_none())
            .take(AHEAD);
        let mut jobs: Vec<Job> = first
            .iter()
            .chain(ahead)
            .map(|id| Job { project_id: project_id.to_string(), photo_id: id.clone(), attempt: 0 })
            .collect();
        let state = {
            let mut q = self.advisor.queue.lock();
            let mut state = AdviceState::Queued;
            q.running_wanted = false;
            if let Some((running, running_state)) = q.running.as_ref() {
                if let Some(i) =
                    jobs.iter().position(|j| j.project_id == running.project_id && j.photo_id == running.photo_id)
                {
                    if i == 0 && !first.is_empty() {
                        state = running_state.clone();
                    }
                    jobs.remove(i);
                    q.running_wanted = true;
                }
            }
            // A second try already queued keeps its place.
            for j in &mut jobs {
                if let Some(retry) = q.wanted.iter().find(|w| w.project_id == j.project_id && w.photo_id == j.photo_id)
                {
                    j.attempt = retry.attempt;
                }
            }
            q.wanted = jobs.into();
            q.stop_helper = false;
            state
        };
        self.advisor.wake.notify_all();
        self.ensure_advisor_worker();
        state
    }

    /// The advisor's next answer in a conversation about `photo_id`, which
    /// starts from its comment: `messages` are the exchanges since (the
    /// photographer's last). Answers at once; the answer comes as
    /// `advisor-chat` events, before any other comment. Errors:
    /// `plusRequired`, `advisorUnavailable`.
    pub fn advisor_chat(self: &Arc<Self>, project_id: &str, photo_id: &str, messages: Vec<ChatMessage>) -> Result<()> {
        if !self.advisor_allowed() {
            return Err(EngineError::PlusRequired);
        }
        if !self.advisor_pack.is_ready() {
            return Err(EngineError::Remote {
                code: "advisorUnavailable".into(),
                message: "the advisor pack is not installed".into(),
            });
        }
        if messages.last().map(|m| m.role.as_str()) != Some("user") {
            return Err(EngineError::Remote {
                code: "invalidArgument".into(),
                message: "the last message is the photographer's".into(),
            });
        }
        {
            let mut q = self.advisor.queue.lock();
            q.chat = Some(ChatJob { project_id: project_id.into(), photo_id: photo_id.into(), messages });
            q.chat_cancel = false;
            // The comment under way (another photo, ahead) waits.
            q.running_wanted = false;
        }
        self.advisor.wake.notify_all();
        self.ensure_advisor_worker();
        Ok(())
    }

    /// Stop the answer under way in a conversation.
    pub fn advisor_chat_cancel(&self) {
        let mut q = self.advisor.queue.lock();
        q.chat = None;
        q.chat_cancel = true;
    }

    /// Nothing to comment any more (the loupe closed, the advisor hidden):
    /// the comment under way is cancelled. The model stays loaded a few
    /// minutes, in case the photographer comes back.
    pub fn stop_advice(&self) {
        let mut q = self.advisor.queue.lock();
        q.wanted.clear();
        q.running_wanted = false;
        drop(q);
        self.advisor.wake.notify_all();
    }

    /// Stop the advisor and its helper now (the pack is being removed).
    pub(crate) fn shut_advisor_down(&self) {
        if self.advisor.worker.lock().as_ref().is_none_or(|h| h.is_finished()) {
            return;
        }
        let mut q = self.advisor.queue.lock();
        q.wanted.clear();
        q.running_wanted = false;
        q.stop_helper = true;
        drop(q);
        self.advisor.wake.notify_all();
        // Its files go next: wait (a few seconds at most) for the helper to
        // let them go.
        for _ in 0..80 {
            let q = self.advisor.queue.lock();
            if q.running.is_none() && !q.stop_helper {
                break;
            }
            drop(q);
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn ensure_advisor_worker(self: &Arc<Self>) {
        let mut w = self.advisor.worker.lock();
        if w.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let weak = Arc::downgrade(self);
        match std::thread::Builder::new().name("advisor".into()).spawn(move || advisor_loop(weak)) {
            Ok(h) => *w = Some(h),
            Err(e) => log::error!("cannot start the advisor: {e}"),
        }
    }

    /// Seconds a photo measured on this computer.
    fn measured_seconds(&self) -> Option<f32> {
        self.kv_get(SECONDS_KEY).ok().flatten().and_then(|s| s.parse().ok()).filter(|s: &f32| s.is_finite() && *s > 0.0)
    }

    /// Remember how long a comment took: replaces the measure (the pack's
    /// preparation) or smooths it.
    fn record_seconds(&self, seconds: f32, replace: bool) {
        let s = match self.measured_seconds() {
            Some(old) if !replace => 0.7 * old + 0.3 * seconds,
            _ => seconds,
        };
        let _ = self.kv_set(SECONDS_KEY, &format!("{s:.2}"));
    }

    /// The model's two files.
    fn advisor_files(&self) -> (PathBuf, PathBuf) {
        let p = &self.advisor_pack;
        let file = |projector: bool| {
            p.files
                .iter()
                .find(|f| f.id.ends_with("mmproj") == projector)
                .map(|f| p.dir.join(&f.file))
                .unwrap_or_default()
        };
        (file(false), file(true))
    }

    /// What can run the model here: on a Mac the chip (nothing to ask), on
    /// a PC what the helper finds; `None` without any build of the helper.
    fn advisor_devices(&self) -> Option<Vec<Device>> {
        let bins = helper::binaries();
        if bins.is_empty() {
            return None;
        }
        if cfg!(target_os = "macos") {
            return Some(Vec::new());
        }
        self.advisor.devices.get_or_init(|| helper::probe_devices(&bins)).clone()
    }

    /// The GPU failed here with this version of the app.
    fn gpu_failed(&self) -> bool {
        self.advisor.cpu_only.load(Ordering::SeqCst)
            || self.kv_get(CPU_KEY).ok().flatten().is_some_and(|v| v == APP_VERSION)
    }

    /// From now on the processor runs the model, for this version.
    fn fall_back_to_cpu(&self, why: &str) {
        if !self.gpu_failed() {
            log::warn!("advisor: the GPU failed ({}): the processor runs the model", crate::redact::redact(why));
        }
        self.advisor.cpu_only.store(true, Ordering::SeqCst);
        let _ = self.kv_set(CPU_KEY, APP_VERSION);
    }

    /// Threads for the processor's share of the work: a few when the GPU
    /// computes, the cores when the processor does it all.
    fn helper_mode(&self, cpu: bool) -> Mode {
        let cores = crate::system::cpu_cores();
        let threads = if !cpu {
            4
        } else if cfg!(target_os = "macos") {
            cores.clamp(4, 12)
        } else {
            // Hyper-threading: one thread a physical core.
            (cores / 2).clamp(4, 12)
        };
        Mode { cpu, threads }
    }

    /// The helper with the model loaded: each build in turn (on Windows,
    /// Vulkan then the processor's), on the GPU unless it failed here, then
    /// on the processor.
    fn start_helper(&self) -> std::result::Result<(Helper, u64, String), String> {
        let bins = helper::binaries();
        if bins.is_empty() {
            return Err("this build of the app has no advisor".into());
        }
        let (model, mmproj) = self.advisor_files();
        let mut last = String::new();
        for cpu in [false, true] {
            if !cpu && self.gpu_failed() {
                continue;
            }
            for bin in &bins {
                match Helper::start(bin, &model, &mmproj, self.helper_mode(cpu), START_TIMEOUT) {
                    Ok((h, load_ms, device)) => {
                        log::info!("advisor: model loaded in {load_ms} ms on {device}");
                        return Ok((h, load_ms, device));
                    }
                    Err(e) => last = e,
                }
            }
            if !cpu {
                self.fall_back_to_cpu(&last);
            }
        }
        Err(last)
    }

    /// The facts, verdict, language and key of a photo's comment.
    fn advice_input(&self, project_id: &str, photo_id: &str) -> Result<Input> {
        let state = self.state(project_id)?;
        let st = state.lock();
        let asset = st
            .assets
            .iter()
            .find(|a| a.id == photo_id)
            .cloned()
            .ok_or_else(|| EngineError::PhotoNotFound(photo_id.to_string()))?;
        let (facts, verdict) = facts::facts(&st, photo_id).ok_or_else(|| EngineError::Remote {
            code: "notAnalyzed".into(),
            message: "the photo is not analysed yet".into(),
        })?;
        let row = st.analyses.get(photo_id);
        let language = prompt::comment_language(&self.settings.read().language);
        let model = self.advisor_pack.files.iter().map(|f| f.sha256.as_str()).collect::<Vec<_>>().join("+");
        let key = crate::sha1_hex(&format!(
            "{}|{model}|{language}|{facts}|{}|{}",
            prompt::PROMPT_VERSION,
            row.map(|r| r.file_size).unwrap_or(0),
            row.map(|r| r.file_mtime).unwrap_or(0),
        ));
        Ok(Input { facts, verdict, language, key, asset })
    }

    /// The comment kept for this photo, when still valid.
    fn kept_advice(&self, project_id: &str, photo_id: &str) -> Result<Option<AdviceState>> {
        let input = match self.advice_input(project_id, photo_id) {
            Ok(i) => i,
            // Not analysed yet: nothing kept, the queue says why later.
            Err(EngineError::Remote { .. }) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(self.kept_for(project_id, photo_id, &input.key))
    }

    fn kept_for(&self, project_id: &str, photo_id: &str, key: &str) -> Option<AdviceState> {
        let (stored_key, json) = self.store.lock().advice_get(project_id, photo_id).ok().flatten()?;
        let advice: Advice = (stored_key == key).then(|| serde_json::from_str(&json).ok()).flatten()?;
        Some(AdviceState::Done { advice, seconds: None })
    }

    /// The photo at about 0.5 MP, upright, as RGB.
    fn advisor_image(&self, asset: &PhotoAsset, pixels: f32) -> Result<Image> {
        let preview = match cull_decode::load_preview(&asset.primary, 1024) {
            Ok(p) => p,
            Err(e) => match asset.companions.iter().find(|c| c.kind == FileKind::Jpeg) {
                Some(twin) => cull_decode::load_preview(twin, 1024)?,
                None => return Err(e.into()),
            },
        };
        let img = preview.image;
        let (w, h) = img.dimensions();
        let scale = (pixels / (w as f32 * h as f32)).sqrt().min(1.0);
        let img = if scale < 1.0 {
            let (nw, nh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
            image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let (width, height) = img.dimensions();
        Ok(Image::Rgb { width, height, rgb: base64::engine::general_purpose::STANDARD.encode(img.as_raw()) })
    }

    fn emit_advice(&self, job: &Job, state: AdviceState) {
        {
            let mut q = self.advisor.queue.lock();
            if let Some((running, s)) = q.running.as_mut() {
                if running == job {
                    *s = state.clone();
                }
            }
        }
        self.events().emit(
            "advice",
            serde_json::json!({ "projectId": job.project_id, "photoId": job.photo_id, "state": state }),
        );
    }

    fn still_wanted(&self) -> bool {
        self.advisor.queue.lock().running_wanted
    }

    /// One comment (worker thread).
    fn run_advice(&self, helper: &mut Option<Helper>, job: &Job) {
        let fail = |code: &str, message: String| {
            log::warn!("advisor: {code}: {}", crate::redact::redact(&message));
            self.emit_advice(job, AdviceState::Failed { code: code.into(), message: crate::redact::redact(&message) });
        };
        let input = match self.advice_input(&job.project_id, &job.photo_id) {
            Ok(i) => i,
            Err(e) => return fail(e.code(), e.to_string()),
        };
        if job.attempt == 0 {
            if let Some(done) = self.kept_for(&job.project_id, &job.photo_id, &input.key) {
                return self.emit_advice(job, done);
            }
        }
        if helper.is_none() {
            self.emit_advice(job, AdviceState::Loading);
            match self.start_helper() {
                Ok((h, _, _)) => *helper = Some(h),
                Err(message) => return fail("advisorFailed", message),
            }
        }
        let started = Instant::now();
        let image = match self.advisor_image(&input.asset, IMAGE_PIXELS) {
            Ok(i) => i,
            Err(e) => return fail(e.code(), e.to_string()),
        };
        self.emit_advice(job, AdviceState::Reading);
        let id = self.advisor.run_id.fetch_add(1, Ordering::SeqCst);
        let request = Request::Run(RunRequest {
            id,
            system: prompt::system_prompt(input.language),
            user: prompt::user_text(&input.facts),
            image,
            schema: prompt::schema(),
            sampling: prompt::sampling(job.attempt),
        });
        let Some(h) = helper.as_mut() else { return };
        if let Err(message) = h.send(&request) {
            *helper = None;
            return fail("advisorFailed", message);
        }
        let mut cancel_sent = false;
        loop {
            if !cancel_sent && !self.still_wanted() {
                let _ = h.send(&Request::Cancel { id });
                cancel_sent = true;
            }
            if started.elapsed() > RUN_TIMEOUT {
                if let Some(mut h) = helper.take() {
                    h.stop();
                }
                return fail("timeout", format!("no comment after {} s", RUN_TIMEOUT.as_secs()));
            }
            match h.recv(Duration::from_millis(200)) {
                None | Some(Line::Event(Event::Started { .. } | Event::Ready { .. } | Event::Delta { .. })) => {}
                Some(Line::Event(Event::Writing { .. })) => {
                    self.emit_advice(job, AdviceState::Writing { progress: 0.05 })
                }
                Some(Line::Event(Event::Progress { tokens, .. })) => self.emit_advice(
                    job,
                    AdviceState::Writing { progress: (tokens as f32 / EXPECTED_TOKENS).clamp(0.05, 0.95) },
                ),
                Some(Line::Event(Event::Cancelled { .. })) => return,
                Some(Line::Event(Event::Failed { message, .. })) => return fail("advisorFailed", message),
                Some(Line::Closed) => {
                    let why = h.why_closed();
                    *helper = None;
                    // A graphics driver that crashes: the photo again, on
                    // the processor.
                    if !self.gpu_failed() {
                        self.fall_back_to_cpu(&why);
                        let mut q = self.advisor.queue.lock();
                        if q.running_wanted {
                            q.wanted.push_front(job.clone());
                        }
                        return;
                    }
                    return fail("advisorFailed", why);
                }
                Some(Line::Event(Event::Done { text, .. })) => {
                    let seconds = started.elapsed().as_secs_f32();
                    return self.finish_advice(job, &input, &text, seconds);
                }
            }
        }
    }

    /// The answer came: tidied, kept and shown, or asked again once.
    fn finish_advice(&self, job: &Job, input: &Input, text: &str, seconds: f32) {
        let cleaned = clean::clean(text, input.verdict, input.language);
        let retry = match &cleaned {
            Ok(c) => c.retry.map(str::to_string),
            Err(e) => Some(e.clone()),
        };
        if let (Some(why), 0) = (retry.as_deref(), job.attempt) {
            log::info!("advisor: asking again ({why})");
            let mut q = self.advisor.queue.lock();
            if q.running_wanted {
                q.wanted.push_front(Job { attempt: 1, ..job.clone() });
            }
            return;
        }
        match cleaned {
            Ok(c) => {
                if let Ok(json) = serde_json::to_string(&c.advice) {
                    let _ = self.store.lock().advice_put(
                        &job.project_id,
                        &job.photo_id,
                        &input.key,
                        &json,
                        (seconds * 1000.0) as i64,
                        crate::now_ms(),
                    );
                }
                if job.attempt == 0 {
                    self.record_seconds(seconds, false);
                }
                self.emit_advice(job, AdviceState::Done { advice: c.advice, seconds: Some(seconds) });
            }
            Err(message) => {
                log::warn!("advisor: {message}");
                self.emit_advice(job, AdviceState::Failed { code: "advisorFailed".into(), message });
            }
        }
    }

    fn emit_chat(&self, job: &ChatJob, state: ChatState) {
        self.events().emit(
            "advisor-chat",
            serde_json::json!({ "projectId": job.project_id, "photoId": job.photo_id, "state": state }),
        );
    }

    /// One answer of a conversation (worker thread).
    fn run_chat(&self, helper: &mut Option<Helper>, job: &ChatJob) {
        let fail = |code: &str, message: String| {
            log::warn!("advisor chat: {code}: {}", crate::redact::redact(&message));
            self.emit_chat(job, ChatState::Failed { code: code.into(), message: crate::redact::redact(&message) });
        };
        self.emit_chat(job, ChatState::Thinking);
        let input = match self.advice_input(&job.project_id, &job.photo_id) {
            Ok(i) => i,
            Err(e) => return fail(e.code(), e.to_string()),
        };
        let Some(AdviceState::Done { advice, .. }) = self.kept_for(&job.project_id, &job.photo_id, &input.key) else {
            return fail("noAdvice", "the photo has no comment to discuss yet".into());
        };
        if helper.is_none() {
            match self.start_helper() {
                Ok((h, _, _)) => *helper = Some(h),
                Err(message) => return fail("advisorFailed", message),
            }
        }
        let started = Instant::now();
        let image = match self.advisor_image(&input.asset, CHAT_PIXELS) {
            Ok(i) => i,
            Err(e) => return fail(e.code(), e.to_string()),
        };
        // The comment, then the latest exchanges (whole ones: the first
        // kept is the photographer's).
        let mut recent: Vec<&ChatMessage> = job.messages.iter().rev().take(CHAT_MESSAGES).collect();
        recent.reverse();
        while recent.first().is_some_and(|m| m.role != "user") {
            recent.remove(0);
        }
        let mut turns = vec![
            Turn { role: Role::User, text: prompt::chat_opening(&input.facts) },
            Turn {
                role: Role::Assistant,
                text: prompt::advice_as_text(&advice.strengths, &advice.issues, input.language),
            },
        ];
        turns.extend(recent.iter().map(|m| Turn {
            role: if m.role == "user" { Role::User } else { Role::Assistant },
            text: m.text.trim().to_string(),
        }));
        let id = self.advisor.run_id.fetch_add(1, Ordering::SeqCst);
        let request = Request::Chat(ChatRequest {
            id,
            conversation: crate::sha1_hex(&format!("{}|{}|{}", job.project_id, job.photo_id, input.key)),
            system: prompt::chat_system_prompt(input.language),
            turns,
            image,
            sampling: prompt::chat_sampling(job.messages.len() as u32),
        });
        let Some(h) = helper.as_mut() else { return };
        if let Err(message) = h.send(&request) {
            *helper = None;
            return fail("advisorFailed", message);
        }
        let mut text = String::new();
        let mut cancel_sent = false;
        loop {
            if !cancel_sent && self.advisor.queue.lock().chat_cancel {
                let _ = h.send(&Request::Cancel { id });
                cancel_sent = true;
            }
            if started.elapsed() > RUN_TIMEOUT {
                if let Some(mut h) = helper.take() {
                    h.stop();
                }
                return fail("timeout", format!("no answer after {} s", RUN_TIMEOUT.as_secs()));
            }
            match h.recv(Duration::from_millis(100)) {
                Some(Line::Event(Event::Delta { text: piece, .. })) => {
                    text.push_str(&piece);
                    self.emit_chat(job, ChatState::Writing { text: text.trim_start().to_string() });
                }
                Some(Line::Event(Event::Done { text, .. })) => {
                    return self.emit_chat(job, ChatState::Done { text, seconds: started.elapsed().as_secs_f32() });
                }
                Some(Line::Event(Event::Cancelled { .. })) => return,
                Some(Line::Event(Event::Failed { message, .. })) => return fail("advisorFailed", message),
                Some(Line::Closed) => {
                    let why = h.why_closed();
                    *helper = None;
                    return fail("advisorFailed", why);
                }
                _ => {}
            }
        }
    }

    /// The advisor pack's preparation (its worker thread): the helper loads
    /// the model and comments a drawn image, which measures how long a photo
    /// takes here. Errors: `(code, model, message)`, `checkFailed` when the
    /// model does not run on this computer.
    pub(crate) fn prepare_advisor(
        &self,
        progress: &dyn Fn(f32),
    ) -> std::result::Result<(), (&'static str, Option<String>, String)> {
        if helper::binaries().is_empty() {
            return Err(("unsupported", None, "this build of the app has no advisor helper".to_string()));
        }
        progress(0.05);
        let on_gpu = !self.gpu_failed();
        match self.try_prepare(progress) {
            // A GPU that loads the model but crashes or fails computing on
            // it: once more, on the processor.
            Err(Prep::Gpu(message)) if on_gpu => {
                self.fall_back_to_cpu(&message);
                self.try_prepare(progress).map_err(Prep::into_failure)
            }
            r => r.map_err(Prep::into_failure),
        }
    }

    /// One try of the preparation: start the helper, comment the test image.
    fn try_prepare(&self, progress: &dyn Fn(f32)) -> std::result::Result<(), Prep> {
        // start_helper already falls back to the processor when the GPU
        // cannot start.
        let (mut h, load_ms, device) = self.start_helper().map_err(Prep::Other)?;
        progress(0.4);
        let language = prompt::comment_language(&self.settings.read().language);
        let request = Request::Run(RunRequest {
            id: 1,
            system: prompt::system_prompt(language),
            user: prompt::user_text(
                "- Verdict of the sorting: Selected (score 80/100), no defect found.\n- Faces: none detected.",
            ),
            image: test_image(),
            schema: prompt::schema(),
            sampling: prompt::sampling(0),
        });
        h.send(&request).map_err(Prep::Gpu)?;
        let started = Instant::now();
        loop {
            match h.recv(RUN_TIMEOUT.saturating_sub(started.elapsed())) {
                Some(Line::Event(Event::Writing { .. })) => progress(0.6),
                Some(Line::Event(Event::Progress { tokens, .. })) => {
                    progress(0.6 + 0.35 * (tokens as f32 / EXPECTED_TOKENS).min(1.0))
                }
                Some(Line::Event(Event::Done { text, timings, .. })) => {
                    clean::clean(&text, Verdict::Keep, language).map_err(Prep::Other)?;
                    let seconds = started.elapsed().as_secs_f32();
                    log::info!(
                        "advisor: prepared on {device} (model loaded in {load_ms} ms, test comment in {seconds:.1} s: {} tokens read, {} written)",
                        timings.prompt_tokens,
                        timings.output_tokens
                    );
                    self.record_seconds(seconds, true);
                    h.stop();
                    progress(1.0);
                    return Ok(());
                }
                Some(Line::Event(Event::Failed { message, .. })) => return Err(Prep::Gpu(message)),
                Some(Line::Closed) => return Err(Prep::Gpu(h.why_closed())),
                Some(Line::Event(_)) => {}
                None => return Err(Prep::Other("the test comment took too long".into())),
            }
        }
    }
}

/// Why a preparation failed: what the GPU may have caused (the helper crashed
/// or failed computing), or anything else (a wrong answer, too slow).
enum Prep {
    Gpu(String),
    Other(String),
}

impl Prep {
    /// The pack's failure: `checkFailed`, the model does not run here.
    fn into_failure(self) -> (&'static str, Option<String>, String) {
        match self {
            Prep::Gpu(m) | Prep::Other(m) => ("checkFailed", None, m),
        }
    }
}

/// A landscape drawn for the pack's test comment: sky, sun, hills.
fn test_image() -> Image {
    let (w, h) = (768u32, 512u32);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let hill = 0.62 + 0.08 * (fx * 6.0).sin();
            let sun = ((fx - 0.7).powi(2) + (fy - 0.3).powi(2)).sqrt() < 0.07;
            let p = if sun {
                [250, 220, 120]
            } else if fy > hill {
                [(40.0 + 60.0 * fy) as u8, (110.0 + 40.0 * fx) as u8, 50]
            } else {
                [(120.0 + 100.0 * fy) as u8, (160.0 + 60.0 * fy) as u8, 235]
            };
            rgb.extend_from_slice(&p);
        }
    }
    Image::Rgb { width: w, height: h, rgb: base64::engine::general_purpose::STANDARD.encode(rgb) }
}

/// The worker: one comment at a time, the helper started on the first and
/// stopped after [`IDLE`]. Holds the engine only while it works, so an
/// engine dropped (tests, the CLI) ends it.
fn advisor_loop(weak: Weak<Engine>) {
    let mut helper: Option<Helper> = None;
    let mut idle_since = Instant::now();
    loop {
        let Some(engine) = weak.upgrade() else { break };
        let job = {
            let mut q = engine.advisor.queue.lock();
            if q.shutdown {
                break;
            }
            if q.stop_helper {
                if let Some(mut h) = helper.take() {
                    h.stop();
                }
                q.stop_helper = false;
            }
            if let Some(chat) = q.chat.take() {
                q.chat_cancel = false;
                drop(q);
                engine.run_chat(&mut helper, &chat);
                idle_since = Instant::now();
                continue;
            }
            match q.wanted.pop_front() {
                Some(job) => {
                    q.running = Some((job.clone(), AdviceState::Reading));
                    q.running_wanted = true;
                    Some(job)
                }
                None => {
                    engine.advisor.wake.wait_for(&mut q, Duration::from_secs(1));
                    None
                }
            }
        };
        match job {
            Some(job) => {
                engine.run_advice(&mut helper, &job);
                engine.advisor.queue.lock().running = None;
                idle_since = Instant::now();
            }
            None if helper.is_some() && idle_since.elapsed() >= IDLE => {
                if let Some(mut h) = helper.take() {
                    h.stop();
                }
                log::info!("advisor: stopped after {} minutes without photos", IDLE.as_secs() / 60);
            }
            None => {}
        }
    }
    if let Some(mut h) = helper {
        h.stop();
    }
}

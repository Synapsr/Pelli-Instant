//! The local photo advisor's protocol: what the engine and the
//! `pelli-advisor` helper say to each other.
//!
//! The helper is a separate process so that the vision model (a few GB of
//! memory, llama.cpp on the GPU) never takes the app down with it, and is
//! freed as soon as the engine no longer needs it. The engine starts it with
//! the model files:
//!
//! ```text
//! pelli-advisor --model <model.gguf> --mmproj <projector.gguf> [--ctx 4096] [--threads 4] [--cpu]
//! pelli-advisor --devices      # what can run the model here, as JSON ([`Device`])
//! ```
//!
//! then writes one JSON [`Request`] per line on its standard input and reads
//! one JSON [`Event`] per line on its standard output. Nothing else is
//! printed there (llama.cpp's own messages go to the standard error). The
//! helper loads the model, says [`Event::Ready`], then runs the requests one
//! after the other; it quits when its standard input closes, so it never
//! outlives the app, crash included. No network, no file written.
//!
//! The system prompt of the last run stays evaluated: a run with the same
//! `system` text starts after it (about 750 tokens, 2 to 5 s less a photo).
//!
//! A [`Request::Chat`] goes on a conversation about one photo: the image and
//! the turns already read stay in the model's context from one message to
//! the next, so a new message only reads itself. Its answer is free text,
//! streamed as [`Event::Delta`]s.

use serde::{Deserialize, Serialize};

/// Where the image goes in [`RunRequest::user`].
pub const MEDIA_MARKER: &str = "<__media__>";

/// A line written to the helper's standard input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Request {
    /// Comment one image. Answered by [`Event::Started`], [`Event::Writing`],
    /// [`Event::Progress`], then [`Event::Done`], [`Event::Cancelled`] or
    /// [`Event::Failed`].
    Run(RunRequest),
    /// The next answer of a conversation about a photo. Answered by
    /// [`Event::Started`], [`Event::Writing`], [`Event::Delta`]s, then
    /// [`Event::Done`] (the whole answer), [`Event::Cancelled`] or
    /// [`Event::Failed`].
    Chat(ChatRequest),
    /// Stop the run `id` if it is under way (or before it starts).
    Cancel { id: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRequest {
    pub id: u64,
    /// The same for every message of one conversation: when the turns of
    /// the last answer start this request's, only the new ones are read.
    pub conversation: String,
    pub system: String,
    /// The conversation so far, the photographer's message last; the first
    /// turn (the photographer's) holds [`MEDIA_MARKER`] where the image goes.
    pub turns: Vec<Turn>,
    pub image: Image,
    pub sampling: Sampling,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub role: Role,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRequest {
    pub id: u64,
    /// The system prompt: kept evaluated from one run to the next.
    pub system: String,
    /// The photographer's turn, with [`MEDIA_MARKER`] where the image goes.
    pub user: String,
    pub image: Image,
    /// JSON schema the answer follows (constrained decoding).
    pub schema: serde_json::Value,
    pub sampling: Sampling,
}

/// The image, either decoded (RGB, 8 bits a channel) or as a file the
/// helper decodes (JPEG, PNG: tests and benchmarks).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Image {
    #[serde(rename_all = "camelCase")]
    Rgb {
        width: u32,
        height: u32,
        /// `width × height × 3` bytes, base64.
        rgb: String,
    },
    Path {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sampling {
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: i32,
    pub min_p: f32,
    pub seed: u32,
    pub max_tokens: u32,
}

/// A line written by the helper on its standard output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    /// The model is loaded and runs on this computer, on `device` (the GPU
    /// that has some of its layers, else the processor).
    #[serde(rename_all = "camelCase")]
    Ready {
        load_ms: u64,
        n_ctx: u32,
        #[serde(default)]
        device: String,
    },
    /// Run `id` started: the image and the prompt are being read.
    Started {
        id: u64,
    },
    /// The first token of the answer is there.
    #[serde(rename_all = "camelCase")]
    Writing {
        id: u64,
        prompt_ms: u64,
    },
    /// Tokens written so far (every few tokens).
    Progress {
        id: u64,
        tokens: u32,
    },
    /// The next piece of a chat answer (whole UTF-8 characters).
    Delta {
        id: u64,
        text: String,
    },
    Done {
        id: u64,
        text: String,
        timings: Timings,
    },
    Cancelled {
        id: u64,
    },
    /// `id`: `None` when the helper itself fails (loading the model).
    Failed {
        id: Option<u64>,
        message: String,
    },
}

/// What can run the model, as `pelli-advisor --devices` prints it (one JSON
/// array on the standard output).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub name: String,
    /// "NVIDIA GeForce RTX 4070", "Apple M4", the processor's name…
    pub description: String,
    pub kind: DeviceKind,
    /// Bytes; for a GPU, its own memory (a share of the computer's for an
    /// integrated one or a Mac).
    pub memory_total: u64,
    pub memory_free: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    Gpu,
    IntegratedGpu,
    Cpu,
    Accelerator,
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timings {
    /// Reading the image and the prompt, until the first token.
    pub prompt_ms: u64,
    /// Writing the answer.
    pub generate_ms: u64,
    /// Tokens read (the image's included), and those of them already
    /// evaluated by an earlier run (the system prompt).
    pub prompt_tokens: u32,
    pub cached_tokens: u32,
    pub output_tokens: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_tagged_camel_case() {
        let r = Request::Cancel { id: 3 };
        assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"type":"cancel","id":3}"#);
        let e = Event::Writing { id: 1, prompt_ms: 900 };
        assert_eq!(serde_json::to_string(&e).unwrap(), r#"{"type":"writing","id":1,"promptMs":900}"#);
        let image: Image = serde_json::from_str(r#"{"path":"/tmp/a.jpg"}"#).unwrap();
        assert_eq!(image, Image::Path { path: "/tmp/a.jpg".into() });
        let image: Image = serde_json::from_str(r#"{"width":2,"height":1,"rgb":"AAAAAAAA"}"#).unwrap();
        assert!(matches!(image, Image::Rgb { width: 2, height: 1, .. }));
    }
}

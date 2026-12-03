# cull-advisor

The local advisor of Pelli Instant (part of Plus): a vision model on the
photographer's computer comments the photo on screen, at most two strengths
and two weaknesses, in the app's language. This crate is two things:

- **the protocol** (the library, serde only), which `cull-engine` depends on
  without compiling llama.cpp;
- **`pelli-advisor`**, the helper that runs the model (feature `runtime`):
  llama.cpp through [`llama-cpp-2`](https://github.com/utilityai/llama-cpp-rs),
  statically linked and compiled in release mode. On a Mac with Metal (its
  shaders embedded): an 11 MB binary that links only system frameworks. On
  Windows two builds: with Vulkan (feature `vulkan`, the Vulkan SDK to
  build, the runtime that GPU drivers install to start), and for the
  processor alone (`pelli-advisor-cpu.exe`), which the app starts where the
  first cannot. No OpenMP: nothing to install next to them.

```sh
cargo build --release -p cull-advisor --features runtime   # needs CMake
node scripts/build-advisor.mjs                             # + copies it (them, on Windows) for the installer
node scripts/advisor-smoke.mjs --bin target/release/pelli-advisor --model … --mmproj …   # the model runs
```

## Why a separate process

The model takes about 4 GB of memory on the GPU. In its own process, a
failure of llama.cpp (an assertion, the GPU out of memory) never takes the
app down, and its memory is freed as soon as the engine stops it: 5 minutes
after the last photo, when the advisor pack is deleted, and with the app,
crash included, because the helper quits when its standard input closes.
It opens no port and writes no file.

## Protocol

The engine starts it with the pack's two files:

```text
pelli-advisor --model Qwen3.5-4B-Q4_K_M.gguf --mmproj mmproj-Qwen3.5-4B-Q8_0.gguf [--ctx 4096] [--threads 4] [--cpu]
pelli-advisor --devices      # what can run the model here, one JSON array
```

The model's layers go on the GPU as far as its free memory allows, keeping
1.5 GB for the vision encoder and the computation (llama.cpp's own fitting:
every layer on a Mac or a 6 GB card, some on a smaller one), else on the
processor; `--cpu` keeps everything on the processor (the engine's fallback
when a graphics driver fails).

then writes one JSON `Request` per line on its standard input and reads one
JSON `Event` per line on its standard output (llama.cpp's own messages go to
the standard error):

```text
→ {"type":"run","id":1,"system":"…","user":"<__media__>\nFACTS…","image":{"width":866,"height":577,"rgb":"<base64>"},"schema":{…},"sampling":{…}}
← {"type":"ready","loadMs":2362,"nCtx":4096,"device":"Apple M4"}   once, after loading
← {"type":"started","id":1}
← {"type":"writing","id":1,"promptMs":2900}
← {"type":"progress","id":1,"tokens":8}               every 8 tokens
← {"type":"done","id":1,"text":"{\"strengths\":[…],\"issues\":[…]}","timings":{…}}
→ {"type":"cancel","id":2}                            stops run 2, under way or queued
```

- **Image**: decoded RGB (what the engine sends: about 0.5 MP, upright), or a
  file path (`{"path": "…"}`, for tests and benchmarks).
- **Answer**: constrained by the request's JSON schema (llama.cpp's grammar).
  The grammar is checked on the token the samplers pick first and applied to
  the whole vocabulary only when that token breaks it, as llama.cpp's server
  does: the vocabulary has about 250,000 tokens.
- **System prompt**: kept evaluated as a saved state of the sequence: a run
  with the same `system` restores it instead of reading it again (about 760
  tokens, 2 to 3 s less a photo). This works with Qwen3.5's hybrid layers,
  whose recurrent state cannot be cut back like a KV cache.
- **Chat format**: Qwen3.5's (ChatML), its reasoning off (an empty think block
  opens the answer).

The rules, the facts, the tidying of the answer and the queue are the
engine's (`crates/cull-engine/src/advisor/`); the model, its measures and the
choice between three candidates are in [docs/models.md](../../docs/models.md#advisor-the-optional-pack).

# Architecture

Pelli Instant is a [Tauri 2](https://tauri.app) app: a Rust engine split into
small crates, a thin desktop shell, and a React interface that talks to the
engine through one contract.

```
 React interface (src/)
   │  CullApi: commands + events (src/lib/contract.ts)
   ├─ tauri  invoke + Tauri events ─────────────► src-tauri (desktop shell, updater) ─┐
   ├─ http   POST /invoke/<command>, SSE ───────► cull-cli serve (dev) ───────────────┤
   └─ mock   simulated engine, in the browser                                         │
                                                                                      ▼
                                       cull-engine: library, pipeline, decisions, search, export,
                                                    statistics, Plus, telemetry, Pelli account,
                                                    Maximum pack
                                         ├─ cull-decode    files, EXIF, RAW previews
                                         ├─ cull-ml        ONNX models (faces, eyes, expression, CLIP;
                                         │                 the Maximum pack's models)
                                         ├─ cull-analysis  focus, exposure, groups, verdicts, XMP
                                         └─ cull-types     shared types
```

## Crates

| Crate | Role |
| --- | --- |
| `cull-types` | The types every crate and the interface speak: photos, measures, faces, verdicts, settings, precision. Serialised in camelCase so the interface reads them as they are. Serde only, no heavy dependency. |
| `cull-decode` | Scans a folder (RAW + JPEG pairs, sidecars; hidden and system folders skipped, and the folders an export filled, which hold the `.pelli-instant-export` marker; symlinks kept inside the folder), reads EXIF, and finds the JPEG preview the camera embedded in each RAW, which it reads with one ranged read and decodes at 1/2, 1/4 or 1/8 size. A camera JPEG's own large preview (MPF) is decoded instead of the full image when it is big enough. RAWs are never demosaiced. See its [README](../crates/cull-decode/README.md) for the formats. |
| `cull-ml` | The neural networks, run by ONNX Runtime through [`ort`](https://ort.pyke.io): YuNet finds faces, MediaPipe Face Mesh measures the eyes and the head pose, the Face Blendshapes read the expression (`expression.rs`: a blink, a squint, a smile) and refine the eye state, CLIP gives each photo an embedding (similar shots, search), and a LAION linear head turns it into an aesthetic score. `maximum.rs` holds the Maximum pack's models (`MaximumModels`, `MaximumText`) and their check against reference outputs. Verifies every model's SHA-256 at load; DirectML when compiled in and working, the CPU otherwise. See [docs/models.md](models.md). |
| `cull-analysis` | Classic image analysis, no neural network: focus (edge width), motion blur, exposure in stops, perceptual hashes, groups of similar shots, scores and verdicts, XMP sidecars. Cheap, deterministic and explainable. Its [README](../crates/cull-analysis/README.md) explains every rule, for photographers and for developers. |
| `cull-engine` | The engine the shell and the CLI drive, and `commands::dispatch`, which maps every command of the contract to a method. Its modules are listed below. |
| `cull-advisor` | The local advisor's protocol (the library, serde only) and the `pelli-advisor` helper (feature `runtime`): llama.cpp (`llama-cpp-2`, compiled in: Metal on a Mac, Vulkan or the processor on Windows) runs the advisor pack's vision model in its own process, one JSON line per request and per event on its standard input and output. See its [README](../crates/cull-advisor/README.md). |
| `cull-cli` | The `pelli-cull` binary: `analyze <folder>` sorts a folder in the terminal (`--precision maximum` with a prepared pack); `serve` exposes the engine over HTTP for the interface in a browser. |
| `src-tauri` | The desktop shell. One invoke handler routes every command to `dispatch` (except the three update commands), engine events become Tauri events, previews are served by the asset protocol (scope: the cache and the folders you opened), the Pelli token goes to the system keychain in release builds, native dialogs pick folders, and `updates.rs` runs the in-app updater. |

### Inside `cull-engine`

| Module | Role |
| --- | --- |
| `lib.rs` | `Engine`: projects, their in-memory state, analyses started in the background, and `Engine::busy` (an analysis, an export, an upload or the Maximum pack under way). |
| `store.rs` | The library: one SQLite database for every project, plus a key/value table (settings, cached account, Plus licence, telemetry install id, the prepared pack) and the analysis runs (photos, duration, precision). |
| `pipeline.rs` | The analysis: decode, measure, store, decide, with the progress events. |
| `export.rs` | XMP sidecars, copy of the selection, move of the rejects. |
| `query.rs` | Search queries into English CLIP prompts (glossary). |
| `stats.rs` | The statistics across every shoot (`stats_overview`): one pass over the decisions already in memory (verdicts are not stored, they are decided again when a project loads, and the home screen loads every project), plus the measured speed summed in SQL from the analysis runs. The totals for everyone, the details with Plus. About 20 ms for 100,000 photos. |
| `settings.rs` | App settings: language, theme, `background`, `precision`, default criteria, `telemetry`, `onboarded`. |
| `system.rs` | Cores, efficiency cores, memory; the background mode's thread count and priority; `KeepAwake`, which keeps a long job at full speed and the computer out of idle sleep. |
| `modelpack.rs` | The optional packs (`PackId`): the Maximum pack and the advisor pack. Download with resume, SHA-256, preparation, loading for an analysis. |
| `advisor/` | The local advisor (Plus): the photo's facts, the prompt, the `pelli-advisor` helper and its queue (the photo on screen, then the next ones), the tidying and the kept comments, and whether this computer suits it. See [docs/models.md](models.md#advisor-the-optional-pack). |
| `plus.rs` | Pelli Instant Plus: the licence (key, device hash, signed token checked offline), the checkout, activation, release and the daily check. |
| `telemetry.rs` | Anonymous telemetry, opt-out: the six events, the random install id, fire-and-forget sending. |
| `account.rs`, `pelli.rs` | The optional Pelli account (browser sign-in, cached account; a Pro or Ultra plan includes Plus) and the client of the Pelli API. |
| `upload.rs`, `uploader.rs` | Sending the selection to a Pelli gallery: what goes (`upload_check`), the gallery and its folders, the upload service. |
| `view.rs`, `commands.rs` | The JSON views of the contract and the command dispatcher. |

## How a shoot flows

1. **Open.** `open_folder` scans the folder (`cull-decode::scan_folder`) and
   creates or reuses a project in the library. A RAW and its JPEG twin become
   one photo, with the RAW as the primary file. Sub-folders that hold the
   export marker (a rejects folder, a copy of the selection) are skipped, so
   a second pass doesn't see what an export put there. A new project starts
   from the default criteria in the settings; the interface shows them
   before its first analysis (`src/components/criteria`).
2. **Decode.** `start_analysis` runs the pipeline (`cull-engine/src/pipeline.rs`)
   in a job that keeps the computer awake (`system::KeepAwake`). Workers
   (rayon) use every core, or, with the `background` setting, fewer threads
   at a low priority: one per efficiency core at background QoS on Apple
   Silicon, half the cores at below-normal priority on Windows. They take
   each photo's embedded preview, scaled down while it is decoded to at
   least 1440 px on the long side when the preview allows, and write a
   480 px thumbnail to the cache.
3. **Measure.** On that preview, `cull-analysis` measures focus, motion blur,
   exposure and hashes on a 1024 px luma copy, and `cull-ml` finds faces,
   their eyes and expression, then the CLIP embedding and the aesthetic
   score, on a working copy of 1280 px at most. Small faces are read on a
   more detailed decode of the same photo, made once when needed. In
   Maximum precision (the setting is Maximum and the pack is ready),
   `analyze_maximum` adds RetinaFace on group photos, DINOv2 for grouping,
   CLIP ViT-L/14 for search and the LAION V2 score, and RF-DETR's subject
   region on photos without a usable face; the pack's models are loaded for
   the analysis and released after it, with at most 8 workers (4 on smaller
   computers).
4. **Store.** A single job thread saves results to SQLite in batches,
   recomputes provisional decisions every second, and emits
   `analysis-photo` and `analysis-progress` so the grid fills in live. A
   photo whose file and models haven't changed is never analysed again; the
   models used (`models_id`) include the precision, so switching it analyses
   the photos again. A run that measured photos is remembered (how many, how
   long from the scan to the decisions, in which precision): the measured
   speed of the statistics.
5. **Decide.** `cull-analysis` groups similar shots (same camera, close in
   time, close embeddings and framing; exact copies whatever their date),
   splits the shoot into moments, scores each photo from 0 to 100 and gives
   it a verdict, Keep, Maybe or Reject, with its reasons, for the project's
   criteria and sensitivity. Groups are always built, so bursts stay
   stacked; the "keep the best of each burst" criterion only decides
   whether the others are marked as duplicates. Changing them (`recompute`) reruns only this
   step, on the stored measures: it is instant.
6. **Review.** What a photo ends up as is `final_decision` in `cull-types`:
   the photographer's flag if there is one (keep or reject), otherwise the
   AI's verdict (Keep → Selected, Maybe → To review, Reject → Rejected).
   Marks (flag, stars, colour label) are saved at once with `set_marks`, and
   never change when the AI's verdicts do. A photo starts from the rating
   its camera wrote in the file (stars, or a reject), unless it is already
   marked or its RAW has an `.xmp` sidecar.
7. **Search.** `search` turns the query into an English CLIP prompt (a
   built-in glossary translates common French, Spanish, German and Italian
   words, colours, clothing and places, `query.rs`), embeds it with the CLIP text model of the project's
   precision (ViT-B/32, or ViT-L/14 from the pack), and ranks the photos by
   cosine similarity with their stored embeddings.
8. **Export.** `export_project` (`export.rs`) writes XMP sidecars next to the
   RAW files only: the stars and colour of each decision from the export
   options, the colour named in the language of the photographer's
   Lightroom (`labelLanguage`, the app language by default: Lightroom
   Classic matches label names against its Color Label Set), Lightroom's
   Pick/Reject flag from the final decision (`xmpDM:pick` and `xmpDM:good`,
   read since Lightroom Classic 13.2), and Pelli's own flag, score, verdict
   and reasons in its own namespace. Everything else in an existing sidecar
   is kept byte for byte, ratings, labels and flags set in another tool are
   kept, and the file is replaced atomically. The export then copies the
   selection (each file through a hidden temporary file, one name suffix
   per photo when a name is taken, earlier copies left alone), moves the
   rejects to `_Rejets Pelli` (a photo's files all together or not at all),
   and leaves the export marker in the folders it filled. Originals are
   never modified or deleted.

## The interface

Built with React 19, [HeroUI](https://heroui.com), Tailwind CSS 4, Zustand,
TanStack Virtual and framer-motion, bundled by Vite.

| Path | Role |
| --- | --- |
| `src/lib/contract.ts` | The contract with the engine: every command (`CullApi`, `COMMANDS`), every event (`CullEvents`, among them `model-pack` and `update-status`), every type, every error code. |
| `src/lib/api/` | The three transports. `tauri.ts`: Tauri `invoke` and events, in the desktop app. `http.ts`: the `pelli-cull serve` bridge, `POST /invoke/<command>` and events as server-sent events, when `VITE_BRIDGE_URL` is set. `mock/`: a simulated engine with procedurally drawn photos, for `pnpm dev`, screenshots and tests. `index.ts` picks one at start-up. |
| `src/store/` | Zustand stores: the app (account, settings, projects), the analysis, the review (filters, selection, marks, undo), the workspace, the export, Plus (`plus-store.ts`), the Maximum pack (`pack-store.ts`), the updates (`update-store.ts`), and the photographer's preferences, kept in the webview's local storage (`prefs-store.ts`: sounds, voice-over, sub-folders…). |
| `src/components/` | One folder per screen or flow: `boot`, `home`, `criteria` (before the first analysis), `analysis`, `review` (grid), `loupe`, `compare`, `export`, `settings`, `precision` (Standard or Maximum, the pack's download), `plus` (the Plus dialog and its settings), `stats` (the Statistics view of the home screen, its locked preview without Plus), `privacy` (the telemetry switch and "What is sent?"), `promo` (the Pelli cards of the free version), `update`, `onboarding` (the welcome tour and its voice-over), plus `ui` for shared components. |
| `src/lib/review/` | Pure logic with tests: keyboard shortcuts (`keyboard.ts`), selection, what the grid shows. |
| `src/lib/i18n/` | 9 languages, `fr.ts` as the reference, kept in sync by a test. |
| `src/assets/onboarding/` | The welcome tour's photos and voice-over, credited in [`CREDITS.md`](../src/assets/onboarding/CREDITS.md). |

## Plus, telemetry and the optional Pelli account

Sorting never needs Pelli: no account, no quota, no sign-in screen. The engine
talks to Pelli (`https://app.pelli.io/api/cull/*`, [docs/pelli-api.md](pelli-api.md);
`PELLI_API_URL` points a debug build elsewhere, for instance at `pnpm fake-pelli`)
for three optional things.

**Pelli Instant Plus** (`plus.rs`): the Maximum pack, the local advisor, AI search, the detailed
statistics and no Pelli cards in the app. It comes from a licence bought for
this computer, or from a signed-in Pelli account on a Pro or Ultra plan; the
licence wins when both.

```
 Pelli Instant                                   browser              app.pelli.io
 plus_checkout ── POST plus/checkout {device hash, lang, platform, appVersion} ──► id, claimToken, Stripe URL
   opens the Stripe Checkout ──────────────► pays ───────────────────────────────► licence active (webhook)
 plus_poll, every 3 s ── POST plus/claim {id, claimToken} ──────────────────────► key + signed token
   token checked offline (Ed25519, this device's hash), kept in the library
```

- **The licence**: one key (`XXXX-XXXX-XXXX-XXXX`) = one computer at a time.
  Pelli binds it to a hash of the computer's id (SHA-256 of
  `pelli-instant-device-v1:` + the macOS IOPlatformUUID, the Windows
  MachineGuid or `/etc/machine-id`) and signs a token the app checks offline
  against the public key compiled in. `plus_activate` binds a key to this
  computer (`invalidKey`, `otherDevice`, `revoked`, `offline`);
  `plus_release` frees it for another computer. At most once a day, online,
  `plus/verify` says whether the licence is still active (released elsewhere,
  refunded); anything else removes it. Offline, the token keeps working.
- **What Plus unlocks in the engine**: `search` and `download_model_pack`
  answer `plusRequired` without it, `precision: "maximum"` runs in
  Standard, and `stats_overview` leaves out its `detail` (the totals stay).
  The pack's download links come from `POST models`, for the licence token
  or the account's Bearer.
- Every change of `PlusStatus` is an engine event `plus`.

**Telemetry** (`telemetry.rs`): anonymous in the free version, linked to the
licence or the Pelli account when Plus is active (`license` in the payload,
or the account's `Authorization`), on by default, off in
*Settings → Privacy* (the welcome tour does not ask). Six events (`onboarding_completed`,
`app_opened` once a day, `analysis_completed`, `export_completed`,
`plus_activated`, `telemetry_disabled`), each with a random install id, the
app version, the system, the processor architecture and the app language;
never a path, a file name, the device hash, the licence or the account. Each
event is sent on its own background thread, 5 s timeout, no retry, nothing
kept on disk. Turning it off sends `telemetry_disabled`, then deletes the
install id; declining during the welcome tour sends nothing at all. The host
starts it with `Engine::start_services`: the CLI's `analyze` and the tests
never send anything.

**The optional Pelli account** (`account.rs`, `pelli.rs`), used to get Plus
through a Pro or Ultra plan, and to send a selection to a gallery:

```
 Pelli Instant                                browser                  app.pelli.io
 auth_start ── POST auth/create-session {deviceName, platform, appVersion} ──► sessionId, authUrl
   opens authUrl ───────────────────────► sign in to Pelli,
                                          "Allow Pelli Instant" ─────────────► approved
 auth_poll, every few seconds ── POST auth/check-session ───────────────────► access token, account
   token → macOS Keychain / Windows Credential Manager (service io.pelli.instant)
```

- **The token** is valid 30 days. When Pelli no longer accepts it, the app
  signs out. Debug builds (a new signature at every build would make macOS
  ask for the keychain password at each launch) and Linux keep it in the
  local library instead.
- **The account** (`me`: name, plan, `plus`) is refreshed at start-up.
  Offline, the last known one is used.

**Sending to a Pelli gallery** (`upload.rs`, `uploader.rs`,
`src/components/export`): an output of the export, for a signed-in
account, and only when the photographer clicks.

```
 Pelli Instant                                                  app.pelli.io, upload service
 upload_check: RAW files alone, size of their embedded previews (local, nothing sent)
 upload_to_pelli ── POST galleries/create {requestId, title, type} ────────► draft gallery
                 ── POST folders/create, one per moment ──────────────────► folders
                 ── POST upload-token {galleryId} ────────────────────────► token, free storage
                 ── POST {uploadUrl}?name=&folder=, 3 at a time ──────────► the photos
```

- **What goes**: the Selected photos (their final decision), each as a
  JPEG, never a RAW: the camera's JPEG twin of a RAW, the file itself for a
  JPEG, and for a RAW alone the largest preview its camera embedded, with
  the RAW's EXIF (`cull_decode::best_jpeg_bytes`). Each JPEG is read straight
  into its request body, built once and reused for every attempt: one copy
  of a photo in memory while it is sent. `upload_check` reads a sample of
  the RAW files alone and gives the long edge of their previews, so the
  interface warns below 2,000 px (1,616 px on a Sony A7 III).
- **Once, then only what is new**: the gallery's `requestId` derives from
  the project, the title and the type, so sending again lands in the same
  gallery (a gallery deleted in Pelli since gets a new one); the photos a
  gallery received (size and date of the file) are kept in the library,
  and sending again only sends the new or changed ones.
- **On the way**: the storage is checked before anything is sent
  (`storage_full`); three uploads at a time, retried after 2, 5 and 15 s,
  with a new upload token on a `401`; a photo whose answer never came is
  not sent again automatically (it may already be in the gallery). No
  network, a refused account or gallery, or `subscription_required` stop
  the batch. Events: `upload-progress`, `upload-done` (with `galleryUrl`,
  the gallery's page in the Pelli dashboard) and `upload-error`;
  `cancel_upload` stops once the photos under way are sent. The upload
  keeps the computer awake and an update waits for it (`Engine::busy`).
- **In the interface**: the gallery card of the export dialog
  (`ExportDialog.tsx`, `GallerySection.tsx`) signs in through the browser,
  links to Pelli's trial or plans, and holds the title and "one folder per
  moment"; existing galleries, the delivery type and the photos To review
  are built but hidden (`SHOW_GALLERY_OPTIONS`). Closed while photos are
  sent, the dialog leaves a pill in the title bar (`UploadPill.tsx`) and a
  notification says when the upload ends (`export-store.ts`).

## The Maximum pack

`cull-engine/src/modelpack.rs` downloads the files of the `maximum` bundle of
`models/manifest.json` into the data folder, from the short-lived links Pelli
hands out to Plus (`POST models`; asked again when the storage says a link
expired), with HTTP range requests (so a
download resumes; SHA-256 of each file; at most about four `model-pack`
events a second), then prepares the pack: `cull_ml::MaximumModels::check`
runs every model on synthetic inputs against reference outputs compiled into
the app. Its states are `absent`, `downloading`, `preparing`, `ready` and
`failed` with a code; choosing Maximum in the interface starts or resumes the
download, going back to Standard pauses it. The details, and the failure
codes, are in [docs/models.md](models.md#how-the-app-downloads-and-checks-it).

## Updates

`src-tauri/src/updates.rs` drives Tauri's updater plugin. Release builds
read `latest.json` from the latest GitHub release eight seconds after
launch, then every six hours, and report only news (an offline computer
hears nothing). The update commands (`update_status`, `check_for_update`,
`install_update`) and the `update-status` event are answered by the shell,
not by the engine; `available` carries the release notes (`notes` of
`latest.json`), which `UpdateDialog` shows once per version, in English or
from the notes' `Français` block, before the pill of the title bars takes
over. Installing downloads the bundle, checks its signature
against the public key in `src-tauri/tauri.conf.json`, waits while
`Engine::busy()` is true, then installs and restarts. Debug builds never
check; `PELLI_INSTANT_DISABLE_UPDATER=1` switches it off in a release build.
How releases are signed is in [docs/contributing.md](contributing.md#signing).

## Where data lives

Nothing is written in your photo folders until you export.

| What | macOS | Windows |
| --- | --- | --- |
| Library: projects, measures, decisions, marks, analysis runs, the photos each Pelli gallery received, settings, Plus licence, telemetry install id (`library.sqlite`) | `~/Library/Application Support/io.pelli.instant/` | `%APPDATA%\io.pelli.instant\` |
| Maximum pack, when downloaded | `models/maximum/` next to the library | `models\maximum\` next to the library |
| Advisor pack, when downloaded; its comments are in the library | `models/advisor/` next to the library | `models\advisor\` next to the library |
| Preview cache, one folder per project | `~/Library/Caches/io.pelli.instant/previews/` | `%LOCALAPPDATA%\io.pelli.instant\previews\` |
| Pelli token (release builds) | Keychain, service `io.pelli.instant` | Credential Manager, `io.pelli.instant` |
| Standard AI models | Inside the app: `Pelli Instant.app/Contents/Resources/models/` | `models\` in the install folder |
| Models already verified (`.verified.json`, by size and date) | Next to the library | Next to the library |

`PELLI_CULL_MODELS` points the app at another folder for the Standard
models. Removing a project deletes its previews and its analysis.
*Settings → Cache* shows the cache size and empties it; the Maximum pack is
not in the cache and stays. The `pelli-cull` CLI keeps its own library and
cache in `./.pelli-cull` unless `--data-dir` says otherwise.

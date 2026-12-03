#!/usr/bin/env bash
# The whole bake-off, step by step (each step can be run on its own):
#   1. photos      prepare-photos.sh
#   2. analysis    pelli-cull analyze --json (+ its library) and facts.mjs
#   3. answers     bench.mjs <model> --phases main      -> outputs/<model>/run.json
#   4. timing      bench.mjs <model> --tag timing       (cold/warm load, 37 photos,
#                  0.5 MP subset, prompt cache on/off), best on a quiet machine
#   5. rating      node rate-server.mjs  (http://localhost:4400), then node results.mjs
# Usage: run-all.sh [photos|analysis|answers|timing|all]
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$here/../.."
data="${BAKEOFF_DATA:-$HOME/advisor-bakeoff-data}"
models_dir="${PELLI_MODELS_DIR:-$HOME/Documents/GitHub/Pelli-Instant/models}"
step="${1:-all}"

if [ "$step" = photos ] || [ "$step" = all ]; then
  bash "$here/prepare-photos.sh"
fi
if [ "$step" = analysis ] || [ "$step" = all ]; then
  [ -x "$repo/target/release/pelli-cull" ] || (cd "$repo" && cargo build --release -p cull-cli)
  mkdir -p "$data/analysis"
  rm -rf "$data/cull-data"
  "$repo/target/release/pelli-cull" analyze "$data/photos" --data-dir "$data/cull-data" --models-dir "$models_dir" --json \
    > "$data/analysis/analysis.json" 2> "$data/analysis/analyze.log"
  node "$here/facts.mjs"
fi
if [ "$step" = answers ] || [ "$step" = all ]; then
  for m in qwen gemma ministral; do node "$here/bench.mjs" "$m" --phases warm,main; done
fi
if [ "$step" = timing ] || [ "$step" = all ]; then
  for m in qwen gemma ministral; do node "$here/bench.mjs" "$m" --tag timing; done
fi

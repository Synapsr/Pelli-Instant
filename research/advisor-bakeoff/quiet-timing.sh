#!/usr/bin/env bash
# Timing-only rerun on a quiet machine: waits until the 1-minute load average
# stays under $THRESH (default 8) for 3 minutes in a row, at most $WAIT minutes
# (default 60), then runs llama-bench (pp512 / tg128) and bench.mjs --tag timing
# for each model. The load average is logged next to every figure, so a run
# that never found a quiet machine says so.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
data="${BAKEOFF_DATA:-$HOME/advisor-bakeoff-data}"
THRESH="${THRESH:-8}"
WAIT="${WAIT:-60}"
log="$data/logs/quiet-timing.log"
mkdir -p "$data/logs"
load1() { sysctl -n vm.loadavg | awk '{print $2}'; }
start=$(date +%s); quiet=0; minload=999
echo "$(date '+%F %T') waiting for load < $THRESH (max $WAIT min)" | tee -a "$log"
while :; do
  l=$(load1)
  if awk -v l="$l" -v t="$THRESH" 'BEGIN{exit !(l<t)}'; then quiet=$((quiet+1)); else quiet=0; fi
  awk -v l="$l" -v m="$minload" 'BEGIN{exit !(l<m)}' && minload=$l
  if [ "$quiet" -ge 6 ]; then echo "$(date '+%F %T') quiet (load $l)" | tee -a "$log"; break; fi
  if [ $(( $(date +%s) - start )) -ge $((WAIT*60)) ]; then
    echo "$(date '+%F %T') never quiet in $WAIT min (lowest 1-min load seen: $minload, now $l): running anyway" | tee -a "$log"; break
  fi
  sleep 30
done
cd "$data/models"
for f in Qwen3.5-4B-Q4_K_M.gguf gemma-4-E4B-it-Q4_0.gguf Ministral-3-3B-Instruct-2512-Q4_K_M.gguf; do
  echo "$(date '+%F %T') llama-bench $f (load $(load1))" | tee -a "$log"
  llama-bench -m "$f" -p 512 -n 128 -r 3 -o md 2>/dev/null | grep -E "^\|" | tee -a "$log"
  echo "  load after: $(load1)" | tee -a "$log"
done
for m in qwen gemma ministral; do
  echo "$(date '+%F %T') timing $m (load $(load1))" | tee -a "$log"
  node "$here/bench.mjs" "$m" --tag timing >> "$log" 2>&1
done
echo "$(date '+%F %T') all done" | tee -a "$log"

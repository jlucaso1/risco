#!/usr/bin/env bash
# History record and drift reading for deterministic budget metrics.
# See bench/budgets.md. History is one JSON line per merge on main.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
budgets_file="$root/tools/budgets.json"

usage() {
    echo "usage: $0 append MEASUREMENTS.json HISTORY.jsonl" >&2
    echo "       $0 drift HISTORY.jsonl [--budgets FILE]" >&2
    echo "       $0 render-md HISTORY.jsonl OUT.md" >&2
    echo "       $0 badge HISTORY.jsonl [--budgets FILE]" >&2
    exit 2
}

die() { echo "budget-history: $*" >&2; exit 2; }

command -v jq >/dev/null 2>&1 || die "jq is required"
mode=${1:?mode required}
shift

parse_budgets_arg() {
    while [[ $# -gt 0 ]]; do
        case $1 in
            --budgets) budgets_file=${2:?--budgets needs a file}; shift 2 ;;
            *) usage ;;
        esac
    done
}

# Flatten one side of a measurements file into a {metric: value} object.
flatten_side() {
    jq '
      . as $s
      | [
          (
            $s.offscreen | to_entries[] | .key as $mode | .value | [
              {key: "offscreen.\($mode).hash", value: .fnv},
              {key: "offscreen.\($mode).alloc_calls", value: .alloc_calls},
              {key: "offscreen.\($mode).alloc_bytes", value: .alloc_bytes},
              {key: "offscreen.\($mode).instructions", value: .instructions},
              {key: "offscreen.\($mode).cg_hash", value: .cg_hash}
            ]
          ),
          (
            $s.sizes | to_entries[] | .key as $id | .value | [
              {key: "size.\($id).bytes", value: .bytes},
              {key: "size.\($id).text", value: .text}
            ]
          ),
          {key: "size.rlib.bytes", value: $s.rlib_bytes},
          (
            $s.upload[] | . as $row | [
              {key: "upload.\($row.sweep).\($row.pattern).\($row.batches).bytes_per_frame", value: $row.bytes_per_frame},
              {key: "upload.\($row.sweep).\($row.pattern).\($row.batches).full_uploads_per_frame", value: $row.full_uploads_per_frame},
              {key: "upload.\($row.sweep).\($row.pattern).\($row.batches).copy_writes_per_frame", value: $row.copy_writes_per_frame}
            ]
          )
        ]
      | flatten
      | map(select(.value != null))
      | from_entries
    '
}

# Print drift rows (first vs last of the most recent arch group) as JSON.
drift_rows() {
    local history=$1
    if [[ ! -s $history ]]; then
        echo "[]"
        return
    fi
    jq -s '
      (last.arch) as $arch
      | map(select(.arch == $arch)) as $group
      | if ($group | length) < 2 then []
        else
          ($group[0].metrics) as $first
          | ($group[-1].metrics) as $last
          | [
              ($first | keys[]) as $id
              | select($last[$id] != null and ($first[$id] | type) == "number" and ($last[$id] | type) == "number" and $first[$id] > 0)
              | {
                  metric: $id,
                  first: $first[$id],
                  last: $last[$id],
                  pct: (((((($last[$id] - $first[$id]) / $first[$id]) * 100) * 100 | round) / 100))
                }
            ]
        end
    ' "$history" | jq -S 'sort_by(.metric)'
}

threshold_for() {
    jq -r --arg id "$1" '
      if ($id | startswith("offscreen.")) and ($id | endswith(".instructions")) then .drift.instructions_pct
      else .drift.sizes_pct end' "$budgets_file"
}

entry_count() {
    local history=$1
    if [[ -s $history ]]; then wc -l <"$history" | tr -d ' '; else echo 0; fi
}

case $mode in
    append)
        measurements=${1:?measurements file required}
        history=${2:?history file required}
        [[ -f $measurements ]] || die "measurements file not found: $measurements"
        [[ -f $budgets_file ]] || die "budgets file not found: $budgets_file"
        commit=$(jq -r .candidate_commit "$measurements")
        commit=${commit%%+dirty}
        # Dedupe against every recorded commit, not only the last.
        # A rerun of an older merge must not append its measurement
        # again after newer commits, or drift would compare the
        # first entry against the replayed old one instead of the
        # latest main measurement.
        if [[ -s $history ]] && [[ $(jq -s --arg c "$commit" 'any(.[]; .commit == $c)' "$history") == true ]]; then
            echo "history already records $commit"
            exit 0
        fi
        # A late rerun of an older merge that never recorded must not
        # become the drift endpoint after a newer commit was
        # recorded. Skip commits that are ancestors of the latest
        # recorded commit. Unrelated or unknown ancestry, such as
        # after a force push, falls through and appends as before.
        if [[ -s $history ]]; then
            last_commit=$(tail -1 "$history" | jq -r .commit)
            if [[ -n $last_commit ]] && git -C "$root" merge-base --is-ancestor "$commit" "$last_commit" 2>/dev/null; then
                echo "history records a newer commit ($last_commit); skipping older $commit"
                exit 0
            fi
        fi
        mkdir -p "$(dirname "$history")"
        metrics_json=$(jq .candidate "$measurements" | flatten_side)
        jq -cn \
            --arg commit "$commit" \
            --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
            --arg arch "$(jq -r .arch "$measurements")" \
            --arg toolchain "$(jq -r .toolchain "$measurements")" \
            --argjson metrics "$metrics_json" \
            '{commit: $commit, date: $date, arch: $arch, toolchain: $toolchain, metrics: $metrics}' \
            >>"$history"
        echo "recorded $commit in $history"
        ;;
    drift)
        history=${1:?history file required}
        shift
        parse_budgets_arg "$@"
        rows=$(drift_rows "$history")
        if [[ $(entry_count "$history") -lt 2 ]]; then
            echo "Drift: insufficient history (fewer than 2 entries for one arch)."
            exit 0
        fi
        echo "# Budget drift"
        echo
        echo "| Metric | First | Last | Change | Limit | Verdict |"
        echo "|---|---|---|---|---|---|"
        exceeded=0
        while IFS=$'\t' read -r metric first last pct; do
            limit=$(threshold_for "$metric")
            verdict=ok
            # jq numeric comparison avoids awk locale issues.
            if [[ $(jq -n --argjson pct "$pct" --argjson limit "$limit" '$pct > $limit') == true ]]; then
                verdict=exceeded
                exceeded=1
            fi
            echo "| $metric | $first | $last | $pct% | $limit% | $verdict |"
        done < <(jq -r '.[] | [.metric, (.first | tostring), (.last | tostring), (.pct | tostring)] | @tsv' <<<"$rows")
        exit "$exceeded"
        ;;
    render-md)
        history=${1:?history file required}
        outfile=${2:?output file required}
        {
            echo "# Budget history"
            echo
            echo "Generated by tools/budget-history.sh from budget-history.jsonl. One row per merge on main."
            echo "Deterministic metrics only, grouped by arch. See bench/budgets.md."
            if [[ ! -s $history ]]; then
                echo
                echo "No history recorded yet."
            else
                echo
                echo "## Instructions and sizes"
                echo
                echo "| Commit | Date | Arch | many instr | visible instr | clipped instr | dots instr | panel bytes | prism bytes | sunward bytes | rlib bytes |"
                echo "|---|---|---|---|---|---|---|---|---|---|---|"
                jq -r '
                  .commit[0:9] as $c | .date as $d | .arch as $a | .metrics as $m
                  | [$c, $d, $a,
                     ($m["offscreen.many.instructions"] // ""),
                     ($m["offscreen.visible.instructions"] // ""),
                     ($m["offscreen.clipped.instructions"] // ""),
                     ($m["offscreen.dots.instructions"] // ""),
                     ($m["size.panel.bytes"] // ""),
                     ($m["size.prism.bytes"] // ""),
                     ($m["size.sunward.bytes"] // ""),
                     ($m["size.rlib.bytes"] // "")]
                  | map(tostring) | @tsv' "$history" |
                    tail -30 |
                    while IFS=$'\t' read -r c d a v1 v2 v3 v4 v5 v6 v7 v8; do
                        echo "| $c | $d | $a | $v1 | $v2 | $v3 | $v4 | $v5 | $v6 | $v7 | $v8 |"
                    done
                echo
                echo "## Upload bytes per frame"
                echo
                echo "| Commit | idle 64 | idle 1024 | moving 64 | moving 1024 | moving objects 8192 | distant3 64 | three_rects 1 | three_rects 64 | three_rects 1024 |"
                echo "|---|---|---|---|---|---|---|---|---|---|"
                jq -r '
                  .commit[0:9] as $c | .metrics as $m
                  | [$c,
                     ($m["upload.equal.idle.64.bytes_per_frame"] // ""),
                     ($m["upload.equal.idle.1024.bytes_per_frame"] // ""),
                     ($m["upload.equal.moving.64.bytes_per_frame"] // ""),
                     ($m["upload.equal.moving.1024.bytes_per_frame"] // ""),
                     ($m["upload.objects.moving.8192.bytes_per_frame"] // ""),
                     ($m["upload.equal.distant3.64.bytes_per_frame"] // ""),
                     ($m["upload.equal.three_rects.1.bytes_per_frame"] // ""),
                     ($m["upload.equal.three_rects.64.bytes_per_frame"] // ""),
                     ($m["upload.equal.three_rects.1024.bytes_per_frame"] // "")]
                  | map(tostring) | @tsv' "$history" |
                    tail -30 |
                    while IFS=$'\t' read -r c v1 v2 v3 v4 v5 v6 v7 v8 v9; do
                        echo "| $c | $v1 | $v2 | $v3 | $v4 | $v5 | $v6 | $v7 | $v8 | $v9 |"
                    done
            fi
        } >"$outfile"
        echo "wrote $outfile"
        ;;
    badge)
        history=${1:?history file required}
        shift
        parse_budgets_arg "$@"
        if [[ $(entry_count "$history") -lt 2 ]]; then
            echo '{"schemaVersion":1,"label":"budgets","message":"collecting","color":"yellow"}'
            exit 0
        fi
        rows=$(drift_rows "$history")
        worst_pct=$(jq -r 'if length == 0 then 0 else (max_by(.pct) | .pct) end' <<<"$rows")
        if [[ $(jq -n --argjson p "$worst_pct" '$p <= 0') == true ]]; then
            worst_msg="no drift"
        else
            worst_msg="worst +${worst_pct}%"
        fi
        exceeded=0
        while IFS=$'\t' read -r metric pct; do
            limit=$(threshold_for "$metric")
            if [[ $(jq -n --argjson pct "$pct" --argjson limit "$limit" '$pct > $limit') == true ]]; then
                exceeded=1
            fi
        done < <(jq -r '.[] | [.metric, (.pct | tostring)] | @tsv' <<<"$rows")
        if [[ $exceeded -eq 1 ]]; then
            jq -n --arg msg "$worst_msg" '{schemaVersion: 1, label: "budgets", message: $msg, color: "red"}'
        else
            jq -n --arg msg "$worst_msg" '{schemaVersion: 1, label: "budgets", message: $msg, color: "brightgreen"}'
        fi
        ;;
    *)
        usage ;;
esac

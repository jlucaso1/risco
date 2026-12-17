#!/usr/bin/env bash
# Failure and success cases for tools/budget-check.sh and
# tools/budget-history.sh. Runs on copied fixtures only, with no builds,
# so it also runs on Windows CI where the deterministic gate itself
# does not run.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/target"
scratch=$(mktemp -d "$root/target/budget-test.XXXXXX")
trap 'rm -rf -- "$scratch"' EXIT

ok() { echo "ok - $1"; }
bad() { echo "not ok - $1" >&2; exit 1; }

# Build a measurements fixture. Arguments:
# $1 label, $2 base instructions, $3 candidate instructions,
# $4 candidate fnv, $5 candidate alloc_calls, $6 candidate panel bytes,
# $7 upload bytes delta added on the candidate, $8 candidate commit
fixture() {
    local label=$1 binstr=$2 cinstr=$3 cfnv=$4 calls=$5 panel=$6 udelta=$7 commit=$8
    jq -n --slurpfile b "$root/tools/budgets.json" \
        --argjson binstr "$binstr" --argjson cinstr "$cinstr" \
        --arg cfnv "$cfnv" --argjson calls "$calls" --argjson panel "$panel" \
        --argjson udelta "$udelta" --arg commit "$commit" '
      def side($budgets; $instr; $fnv; $calls; $panel_bytes; $delta):
          {
            offscreen: (
              $budgets.offscreen_modes | map(
                . as $mode | {
                  key: $mode,
                  value: {
                    fnv: $fnv,
                    alloc_calls: $calls,
                    alloc_bytes: 0,
                    instructions: (if ($budgets.callgrind_modes | index($mode)) then $instr else null end),
                    cg_hash: $fnv
                  }
                }
              ) | from_entries
            ),
            sizes: (
              $budgets.size_targets | map({
                key: .id,
                value: {
                  bytes: (if .id == "panel" then $panel_bytes else 300000 end),
                  text: 200000
                }
              }) | from_entries
            ),
            rlib_bytes: 900000,
            upload: ($budgets.upload_rows | map(. + {bytes_per_frame: (.bytes_per_frame + $delta)}))
          };
      $b[0] as $budgets | {
        base_commit: "base0000000",
        candidate_commit: $commit,
        arch: "x86_64",
        toolchain: "fixture",
        base: side($budgets; $binstr; "0123456789abcdef"; 0; 300000; 0),
        candidate: side($budgets; $cinstr; $cfnv; $calls; $panel; $udelta)
      }' >"$scratch/$label.json"
}

compare_case() {
    # $1 label, $2 expected exit code, $3 expected verdict, $4 row check name,
    # $5 optional budgets file (defaults to tools/budgets.json)
    local label=$1 want_code=$2 want_verdict=$3 row_check=$4
    local budgets=${5:-"$root/tools/budgets.json"}
    local out="$scratch/out-$label"
    mkdir -p "$out"
    set +e
    "$root/tools/budget-check.sh" --compare-only "$scratch/$label.json" \
        --budgets "$budgets" --out "$out" >"$out/stdout.md" 2>&1
    local code=$?
    set -e
    if [[ $code != "$want_code" ]]; then
        bad "$label exited $code, wanted $want_code: $(cat "$out/stdout.md")"
    fi
    if ! jq -e --arg v "$want_verdict" '.verdict == $v' "$out/report.json" >/dev/null; then
        bad "$label verdict is not $want_verdict: $(cat "$out/report.json")"
    fi
    case $row_check in
        hash)
            jq -e 'any(.rows[]; .kind == "hash" and .verdict == "exceeded")' \
                "$out/report.json" >/dev/null || bad "$label has no exceeded hash row" ;;
        instructions)
            jq -e '[.rows[] | select(.metric == "offscreen.many.instructions")]
                   | .[0].verdict == "exceeded" and .[0].pct == 5' \
                "$out/report.json" >/dev/null || bad "$label instruction row mismatch" ;;
        attention)
            jq -e 'any(.rows[]; .verdict == "attention")' \
                "$out/report.json" >/dev/null || bad "$label has no attention row" ;;
        alloc)
            jq -e '[.rows[] | select(.metric == "offscreen.many.alloc_calls")]
                   | .[0].verdict == "exceeded"' \
                "$out/report.json" >/dev/null || bad "$label alloc row mismatch" ;;
        size)
            jq -e '[.rows[] | select(.metric == "size.panel.bytes")]
                   | .[0].verdict == "exceeded"' \
                "$out/report.json" >/dev/null || bad "$label size row mismatch" ;;
        upload)
            jq -e '[.rows[] | select(.metric == "upload.equal.three_rects.64")]
                   | .[0].verdict == "exceeded"' \
                "$out/report.json" >/dev/null || bad "$label upload row mismatch" ;;
        ok)
            jq -e 'all(.rows[]; .verdict == "ok")' "$out/report.json" >/dev/null ||
                bad "$label rows are not all ok" ;;
    esac
    ok "$label verdict $want_verdict exit $want_code"
}

fixture equal 10000000 10000000 0123456789abcdef 0 300000 0 cand0000001
compare_case equal 0 ok ok
grep -Fq '| offscreen.many.hash | 0123456789abcdef | 0123456789abcdef |  |  | equal to base | ok |' \
    "$scratch/out-equal/report.md" || bad "hash row columns shifted in report.md"
grep -Fq '| offscreen.many.alloc_calls | 0 | 0 | 0 |  | ≤ 0 calls | ok |' \
    "$scratch/out-equal/report.md" || bad "allocation row columns shifted in report.md"
ok "report preserves empty delta and change columns"

fixture instr5 10000000 10500000 0123456789abcdef 0 300000 0 cand0000002
compare_case instr5 1 exceeded instructions

fixture instr15 10000000 10150000 0123456789abcdef 0 300000 0 cand0000003
compare_case instr15 0 attention attention

fixture hashx 10000000 10000000 fedcba9876543210 0 300000 0 cand0000004
compare_case hashx 1 exceeded hash

# The same pixel change passes only with a declared exemption per mode.
jq '.accepted_pixel_changes = (.offscreen_modes | map({
      mode: ., fnv: "fedcba9876543210", cg_fnv: "fedcba9876543210",
      reason: "fixture declared pixel change"
    }))' "$root/tools/budgets.json" >"$scratch/budgets-exempt.json"
compare_case hashx 0 ok ok "$scratch/budgets-exempt.json"

# An exemption without a reason never applies.
jq '.accepted_pixel_changes = (.offscreen_modes | map({
      mode: ., fnv: "fedcba9876543210", cg_fnv: "fedcba9876543210", reason: ""
    }))' "$root/tools/budgets.json" >"$scratch/budgets-noreason.json"
compare_case hashx 1 exceeded hash "$scratch/budgets-noreason.json"

fixture alloc1 10000000 10000000 0123456789abcdef 1 300000 0 cand0000005
compare_case alloc1 1 exceeded alloc

fixture size3 10000000 10000000 0123456789abcdef 0 309000 0 cand0000006
compare_case size3 1 exceeded size

fixture up288 10000000 10000000 0123456789abcdef 0 300000 288 cand0000007
compare_case up288 1 exceeded upload

# The same upload change passes when the budget file declares the new
# values in the same change. The candidate is judged against the
# declared budget, not against equality with the base upload rows.
jq '.upload_rows |= map(.bytes_per_frame += 288)' \
    "$root/tools/budgets.json" >"$scratch/budgets-upload288.json"
compare_case up288 0 ok ok "$scratch/budgets-upload288.json"

# History: append, dedupe, drift, render, badge.
history="$scratch/history.jsonl"
"$root/tools/budget-history.sh" append "$scratch/equal.json" "$history" >/dev/null
"$root/tools/budget-history.sh" append "$scratch/equal.json" "$history" >/dev/null
[[ $(wc -l <"$history" | tr -d ' ') == 1 ]] || bad "history append did not dedupe the same commit"
ok "history append dedupes the same commit"

badge=$("$root/tools/budget-history.sh" badge "$history")
jq -e '.label == "budgets" and .color == "yellow" and .message == "collecting"' <<<"$badge" >/dev/null ||
    bad "single-entry badge mismatch: $badge"
ok "badge collects with one entry"

"$root/tools/budget-history.sh" drift "$history" >"$scratch/drift1.md" ||
    bad "single-entry drift must pass"
ok "drift with insufficient history passes"

"$root/tools/budget-history.sh" append "$scratch/instr15.json" "$history" >/dev/null
set +e
"$root/tools/budget-history.sh" drift "$history" >"$scratch/drift2.md"
drift_code=$?
set -e
grep -q 'offscreen.many.instructions' "$scratch/drift2.md" ||
    bad "drift output missing instruction metric"
ok "drift table lists instruction metrics (exit $drift_code)"

fixture drift11 10000000 11100000 0123456789abcdef 0 300000 0 cand0000011
"$root/tools/budget-history.sh" append "$scratch/drift11.json" "$history" >/dev/null
set +e
"$root/tools/budget-history.sh" drift "$history" >"$scratch/drift3.md"
drift_code=$?
set -e
[[ $drift_code == 1 ]] ||
    bad "11 percent cumulative drift must fail the drift check, got exit $drift_code: $(cat "$scratch/drift3.md")"
ok "cumulative drift past the instruction limit is reported"

badge=$("$root/tools/budget-history.sh" badge "$history")
jq -e '.color == "red"' <<<"$badge" >/dev/null ||
    bad "exceeded drift badge is not red: $badge"
ok "badge turns red past the drift limit"

# Replaying the first recorded commit after newer commits must not
# append it again or move the drift window back to the old values.
before_lines=$(wc -l <"$history" | tr -d ' ')
"$root/tools/budget-history.sh" append "$scratch/equal.json" "$history" >/dev/null
[[ $(wc -l <"$history" | tr -d ' ') == "$before_lines" ]] ||
    bad "append replayed an older commit that is already recorded"
ok "append dedupes against every recorded commit, not only the last"
badge=$("$root/tools/budget-history.sh" badge "$history")
jq -e '.color == "red"' <<<"$badge" >/dev/null ||
    bad "replayed older commit changed the drift badge: $badge"
ok "replaying an older commit keeps the latest drift verdict"

# A late workflow for an older merge that never recorded must not
# become the drift endpoint after a newer commit was recorded. The
# ancestor pair lives in a scratch repository so the case also
# works in the shallow checkout the Forge job runs in.
late_repo="$scratch/late-repo"
mkdir -p "$late_repo"
git -C "$late_repo" init -q
git -C "$late_repo" config user.name fixture
git -C "$late_repo" config user.email fixture@example.invalid
git -C "$late_repo" commit -q --allow-empty -m older
older=$(git -C "$late_repo" rev-parse HEAD)
git -C "$late_repo" commit -q --allow-empty -m newer
newer=$(git -C "$late_repo" rev-parse HEAD)
jq --arg c "$newer" '.candidate_commit = $c' "$scratch/drift11.json" >"$scratch/newer.json"
jq --arg c "$older" '.candidate_commit = $c' "$scratch/equal.json" >"$scratch/older.json"
late_history="$late_repo/history.jsonl"
(cd "$late_repo" && "$root/tools/budget-history.sh" append "$scratch/newer.json" "$late_history" >/dev/null)
(cd "$late_repo" && "$root/tools/budget-history.sh" append "$scratch/older.json" "$late_history" >/dev/null)
[[ $(wc -l <"$late_history" | tr -d ' ') == 1 ]] ||
    bad "append accepted an older ancestor after a newer commit"
ok "append skips an older ancestor of the latest recorded commit"

"$root/tools/budget-history.sh" render-md "$history" "$scratch/history.md" >/dev/null
grep -q 'Budget history' "$scratch/history.md" || bad "rendered history missing title"
grep -q 'cand00000' "$scratch/history.md" || bad "rendered history missing commit"
ok "rendered history table contains recorded commits"

# A relative --out resolves against the caller directory, even
# though build steps later change into the scratch tree.
mkdir -p "$scratch/relcwd"
set +e
(cd "$scratch/relcwd" && "$root/tools/budget-check.sh" \
    --compare-only "$scratch/equal.json" --out rel-out >stdout.txt 2>&1)
rel_code=$?
set -e
[[ $rel_code == 0 && -f $scratch/relcwd/rel-out/report.md ]] ||
    bad "relative --out failed: $(cat "$scratch/relcwd/stdout.txt")"
ok "relative --out resolves against the caller directory"

# Malformed measurements must not pass as ok.
printf '{"base_commit":"x"}\n' >"$scratch/broken.json"
set +e
"$root/tools/budget-check.sh" --compare-only "$scratch/broken.json" \
    --budgets "$root/tools/budgets.json" --out "$scratch/out-broken" >/dev/null 2>&1
broken_code=$?
set -e
[[ $broken_code != 0 ]] || bad "broken measurements passed the comparison"
ok "broken measurements fail instead of passing"

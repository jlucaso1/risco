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

fixture size5 10000000 10000000 0123456789abcdef 0 315000 0 cand0000006
compare_case size5 1 exceeded size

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

# Drift issue sync against a fake gh that keeps state in a JSON file.
# The fake mirrors real gh JSON shapes. The issue author is
# app/github-actions and comment authors are github-actions.
mkdir -p "$scratch/bin"
cat >"$scratch/bin/gh" <<'FAKE_GH'
#!/usr/bin/env bash
set -euo pipefail
state=${FAKE_GH_STATE:?FAKE_GH_STATE required}
[[ -f $state ]] || echo '[]' >"$state"
rewrite() { jq "$@" "$state" >"$state.tmp" && mv "$state.tmp" "$state"; }
command_name=$1
sub_command=$2
shift 2
case "$command_name/$sub_command" in
    issue/list)
        jq '[.[] | {number, title, state, author}]' "$state" ;;
    issue/view)
        number=$1
        jq --argjson n "$number" \
            'map(select(.number == $n)) | .[0] | {body, comments}' "$state" ;;
    issue/create)
        title=
        body=
        while [[ $# -gt 0 ]]; do
            case $1 in
                --title) title=$2; shift 2 ;;
                --body-file) body=$(cat "$2"); shift 2 ;;
                *) shift ;;
            esac
        done
        number=$(jq '((map(.number) | max) // 0) + 1' "$state")
        rewrite --argjson n "$number" --arg t "$title" --arg b "$body" \
            '. + [{number: $n, title: $t, state: "OPEN",
                   author: {login: "app/github-actions", is_bot: true},
                   body: $b, comments: []}]'
        echo "https://example.invalid/issues/$number" ;;
    issue/comment)
        number=$1
        shift
        body=
        while [[ $# -gt 0 ]]; do
            case $1 in
                --body-file) body=$(cat "$2"); shift 2 ;;
                *) shift ;;
            esac
        done
        rewrite --argjson n "$number" --arg b "$body" \
            'map(if .number == $n
                 then .comments += [{author: {login: "github-actions"}, body: $b}]
                 else . end)' ;;
    issue/close)
        number=$1
        shift
        comment=
        while [[ $# -gt 0 ]]; do
            case $1 in
                --comment) comment=$2; shift 2 ;;
                --reason) shift 2 ;;
                *) shift ;;
            esac
        done
        rewrite --argjson n "$number" --arg b "$comment" \
            'map(if .number == $n
                 then .state = "CLOSED"
                   | .comments += [{author: {login: "github-actions"}, body: $b}]
                 else . end)' ;;
    issue/reopen)
        number=$1
        rewrite --argjson n "$number" \
            'map(if .number == $n then .state = "OPEN" else . end)' ;;
    *)
        echo "fake gh: unsupported command $command_name $sub_command" >&2
        exit 99 ;;
esac
FAKE_GH
chmod +x "$scratch/bin/gh"

sync_issue() {
    # $1 status, $2 drift file, $3 history file, $4 fake gh state file
    PATH="$scratch/bin:$PATH" FAKE_GH_STATE=$4 \
        "$root/tools/budget-drift-issue.sh" "$1" "$2" "$3" >/dev/null
}
bot_count() { jq '[.[] | select(.author.login == "app/github-actions")] | length' "$1"; }
bot_field() { jq -r '[.[] | select(.author.login == "app/github-actions")] | .[0] | '"$2" "$1"; }

sync_state="$scratch/gh-issues.json"
jq -n '[{number: 90, title: "Budget drift detected", state: "OPEN",
         author: {login: "jlucaso1", is_bot: false},
         body: "human notes", comments: []}]' >"$sync_state"
sync_history="$scratch/sync-history.jsonl"
"$root/tools/budget-history.sh" append "$scratch/equal.json" "$sync_history" >/dev/null

fixture sync-exceeded 10000000 11100000 0123456789abcdef 0 300000 0 cand0000020
"$root/tools/budget-history.sh" append "$scratch/sync-exceeded.json" "$sync_history" >/dev/null
set +e
"$root/tools/budget-history.sh" drift "$sync_history" >"$scratch/sync-drift1.md"
sync_code=$?
set -e
[[ $sync_code == 1 ]] || bad "sync fixture drift must exceed, got exit $sync_code"

sync_issue exceeded "$scratch/sync-drift1.md" "$sync_history" "$sync_state"
[[ $(bot_count "$sync_state") == 1 ]] || bad "exceeded drift did not create exactly one bot issue"
[[ $(bot_field "$sync_state" '.state') == OPEN ]] || bad "created drift issue is not open"
jq -e --arg b "$(cat "$scratch/sync-drift1.md")" \
    '[.[] | select(.author.login == "app/github-actions")] | .[0].body == $b' \
    "$sync_state" >/dev/null || bad "created drift issue body is not the drift table"
jq -e '.[] | select(.number == 90)
       | .state == "OPEN" and .body == "human notes" and (.comments | length) == 0' \
    "$sync_state" >/dev/null || bad "human issue with the drift title was modified"
ok "exceeded drift creates one bot issue and leaves a human issue alone"

sync_issue exceeded "$scratch/sync-drift1.md" "$sync_history" "$sync_state"
[[ $(bot_count "$sync_state") == 1 ]] || bad "rerun created a second bot issue"
[[ $(bot_field "$sync_state" '.comments | length') == 0 ]] ||
    bad "rerun with unchanged drift added a comment"
ok "rerun with unchanged drift adds no comment"

fixture sync-exceeded2 10000000 11200000 0123456789abcdef 0 300000 0 cand0000021
"$root/tools/budget-history.sh" append "$scratch/sync-exceeded2.json" "$sync_history" >/dev/null
set +e
"$root/tools/budget-history.sh" drift "$sync_history" >"$scratch/sync-drift2.md"
sync_code=$?
set -e
[[ $sync_code == 1 ]] || bad "second sync fixture drift must exceed, got exit $sync_code"
sync_issue exceeded "$scratch/sync-drift2.md" "$sync_history" "$sync_state"
[[ $(bot_field "$sync_state" '.comments | length') == 1 ]] ||
    bad "changed drift did not add exactly one comment"
jq -e --arg b "$(cat "$scratch/sync-drift2.md")" \
    '[.[] | select(.author.login == "app/github-actions")] | .[0].comments[-1].body == $b' \
    "$sync_state" >/dev/null || bad "drift update comment body mismatch"
ok "changed drift updates the same issue with one comment"

"$root/tools/budget-history.sh" append "$scratch/equal.json" "$scratch/single-history.jsonl" >/dev/null
"$root/tools/budget-history.sh" drift "$scratch/single-history.jsonl" >"$scratch/sync-drift-insufficient.md" ||
    bad "single-entry drift must pass with insufficient history"
sync_issue ok "$scratch/sync-drift-insufficient.md" "$sync_history" "$sync_state"
[[ $(bot_field "$sync_state" '.state') == OPEN ]] ||
    bad "insufficient history closed the drift issue"
[[ $(bot_field "$sync_state" '.comments | length') == 1 ]] ||
    bad "insufficient history added a comment to the drift issue"
ok "insufficient history leaves the drift issue open"

fixture sync-ok 10000000 10000000 0123456789abcdef 0 300000 0 cand0000022
"$root/tools/budget-history.sh" append "$scratch/sync-ok.json" "$sync_history" >/dev/null
"$root/tools/budget-history.sh" drift "$sync_history" >"$scratch/sync-drift-ok.md" ||
    bad "sync fixture drift back at the limit must pass"
latest_commit=$(tail -1 "$sync_history" | jq -r .commit)
latest_date=$(tail -1 "$sync_history" | jq -r .date)
sync_issue ok "$scratch/sync-drift-ok.md" "$sync_history" "$sync_state"
[[ $(bot_field "$sync_state" '.state') == CLOSED ]] ||
    bad "drift issue stayed open after metrics returned within limits"
[[ $(bot_field "$sync_state" '.comments | length') == 2 ]] ||
    bad "closing the drift issue added the wrong number of comments"
jq -e --arg c "$latest_commit" --arg d "$latest_date" \
    '[.[] | select(.author.login == "app/github-actions")]
     | .[0].comments[-1].body | contains($c) and contains($d)' \
    "$sync_state" >/dev/null ||
    bad "close comment does not reference the latest history entry"
jq -e '.[] | select(.number == 90)
       | .state == "OPEN" and .body == "human notes" and (.comments | length) == 0' \
    "$sync_state" >/dev/null || bad "human issue was closed or modified by the ok run"
ok "return within limits closes the issue citing the latest history entry"

sync_issue ok "$scratch/sync-drift-ok.md" "$sync_history" "$sync_state"
[[ $(bot_field "$sync_state" '.state') == CLOSED ]] || bad "ok rerun reopened the drift issue"
[[ $(bot_field "$sync_state" '.comments | length') == 2 ]] ||
    bad "ok rerun added another comment"
ok "ok rerun on a closed issue adds no comment"

fixture sync-exceeded3 10000000 11100000 0123456789abcdef 0 300000 0 cand0000023
"$root/tools/budget-history.sh" append "$scratch/sync-exceeded3.json" "$sync_history" >/dev/null
set +e
"$root/tools/budget-history.sh" drift "$sync_history" >"$scratch/sync-drift3.md"
sync_code=$?
set -e
[[ $sync_code == 1 ]] || bad "third sync fixture drift must exceed, got exit $sync_code"
bot_number=$(bot_field "$sync_state" '.number')
sync_issue exceeded "$scratch/sync-drift3.md" "$sync_history" "$sync_state"
[[ $(bot_count "$sync_state") == 1 ]] || bad "drift after close created a second bot issue"
[[ $(bot_field "$sync_state" '.number') == "$bot_number" ]] ||
    bad "drift after close did not reopen the same issue"
[[ $(bot_field "$sync_state" '.state') == OPEN ]] || bad "reopened drift issue is not open"
[[ $(bot_field "$sync_state" '.comments | length') == 3 ]] ||
    bad "reopening drift added the wrong number of comments"
ok "drift after close reopens the same issue"

sync_issue exceeded "$scratch/sync-drift3.md" "$sync_history" "$sync_state"
[[ $(bot_field "$sync_state" '.comments | length') == 3 ]] ||
    bad "exceeded rerun after reopen added another comment"
ok "exceeded rerun after reopen adds no comment"

empty_state="$scratch/gh-empty.json"
echo '[]' >"$empty_state"
sync_issue ok "$scratch/sync-drift-ok.md" "$sync_history" "$empty_state"
[[ $(jq 'length' "$empty_state") == 0 ]] || bad "ok verdict with no drift issue created an issue"
ok "ok verdict with no drift issue creates nothing"

set +e
PATH="$scratch/bin:$PATH" FAKE_GH_STATE=$empty_state \
    "$root/tools/budget-drift-issue.sh" bogus "$scratch/sync-drift-ok.md" "$sync_history" \
    >/dev/null 2>&1
bogus_code=$?
set -e
[[ $bogus_code != 0 ]] || bad "unknown drift verdict passed the sync script"
ok "drift issue sync rejects an unknown verdict"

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

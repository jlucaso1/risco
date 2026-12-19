#!/usr/bin/env bash
# Sync the single bot-owned budget drift issue with the latest verdict.
# See bench/budgets.md. Run from the Budget history job on main.
set -euo pipefail

title="Budget drift detected"

usage() {
    echo "usage: $0 <exceeded|ok> DRIFT.md HISTORY.jsonl" >&2
    exit 2
}

die() { echo "budget-drift-issue: $*" >&2; exit 2; }

command -v jq >/dev/null 2>&1 || die "jq is required"
command -v gh >/dev/null 2>&1 || die "gh is required"

status=${1:?status required}
[[ $status == exceeded || $status == ok ]] || usage
drift_file=${2:?drift file required}
history=${3:?history file required}
[[ -f $drift_file ]] || die "drift file not found: $drift_file"
[[ -s $drift_file ]] || die "drift file is empty: $drift_file"
[[ -f $history ]] || die "history file not found: $history"

# gh reports the workflow bot as app/github-actions on the issue author
# and as github-actions on comment authors. Act only on an exact-title
# issue from that author, never on a human issue with the same title.
bot_logins='["github-actions", "github-actions[bot]", "app/github-actions"]'

list_json=$(gh issue list --state all --search "\"$title\" in:title" \
    --json number,title,state,author --limit 50)
match=$(jq -r --arg title "$title" --argjson bots "$bot_logins" '
  [ .[]
    | select(.title == $title)
    | select(.author.login as $login | $bots | index($login)) ]
  | sort_by(.number) | last // empty
  | [.number, .state] | @tsv' <<<"$list_json")

if [[ -z $match ]]; then
    if [[ $status == exceeded ]]; then
        gh issue create --title "$title" --body-file "$drift_file"
        echo "created budget drift issue"
    else
        echo "no budget drift issue to close"
    fi
    exit 0
fi

IFS=$'\t' read -r number state <<<"$match"

# Latest text the bot posted, from its newest comment or the issue body
# when it has not commented yet. Comparing against this makes a rerun
# with unchanged drift a no-op instead of another comment.
latest_bot_text() {
    gh issue view "$number" --json body,comments | jq -r --argjson bots "$bot_logins" '
      ([.comments[]?
        | select(.author.login as $login | $bots | index($login))]) as $bot
      | if ($bot | length) > 0 then $bot[-1].body else .body end'
}

if [[ $status == exceeded ]]; then
    if [[ $state == CLOSED ]]; then
        gh issue reopen "$number"
        echo "reopened budget drift issue #$number"
    fi
    latest=$(latest_bot_text)
    if [[ $latest != "$(cat "$drift_file")" ]]; then
        gh issue comment "$number" --body-file "$drift_file"
        echo "updated budget drift issue #$number"
    else
        echo "budget drift issue #$number already has the current drift table"
    fi
    exit 0
fi

if [[ $state == CLOSED ]]; then
    echo "budget drift issue #$number is already closed"
    exit 0
fi

# An ok verdict from too little history proves nothing about the
# limits. Never close the issue on insufficient data.
if grep -q 'insufficient history' "$drift_file"; then
    echo "insufficient drift history, leaving budget drift issue #$number open"
    exit 0
fi

[[ -s $history ]] || die "history file is empty: $history"
last_entry=$(tail -1 "$history")
latest_commit=$(jq -r .commit <<<"$last_entry")
latest_date=$(jq -r .date <<<"$last_entry")
[[ -n $latest_commit && $latest_commit != null ]] || die "latest history entry has no commit"
[[ -n $latest_date && $latest_date != null ]] || die "latest history entry has no date"
close_comment="Budget drift resolved. All metrics are back within the drift limits.

Latest history entry: \`$latest_commit\` recorded $latest_date in \`bench/budget-history.jsonl\`.

$(cat "$drift_file")"
gh issue close "$number" --comment "$close_comment" --reason completed
echo "closed budget drift issue #$number"

#!/usr/bin/env bash
# Paired deterministic budget check. See bench/budgets.md.
#
# Builds the candidate tree and the base ref at the same scratch path
# with the same Cargo command, runs each deterministic workload twice
# per side, and fails if a repeat run differs, if a frame hash
# differs, or if a metric exceeds tools/budgets.json. Wall time never
# gates: it is not reproducible on shared runners.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cargo=${CARGO:-cargo}
# The gate also builds the base tree, and main carries no
# rust-toolchain.toml, so pin the toolchain here instead of
# inheriting whatever default rustup resolves in the scratch
# tree. CI sets the same variable at job level.
export RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-11-13}
# Both sides compile fresh with plain cargo on the pinned nightly.
# The forge store and its --no-store escape hatch left with the
# Forge backend on 2026-12-20. A restored store unit entering only
# one side of the pair used to move sizes and instruction counts
# on identical code. Fresh compiles on this host keep the pair
# comparable.
budgets_file="$root/tools/budgets.json"
compare_jq="$root/tools/budget-compare.jq"
base_ref=main
out_dir=""
compare_only=""

usage() {
    echo "usage: $0 [--base REF] [--out DIR]" >&2
    echo "       $0 --compare-only MEASUREMENTS.json [--budgets FILE] [--out DIR]" >&2
    exit 2
}

while [[ $# -gt 0 ]]; do
    case $1 in
        --base) base_ref=${2:?--base needs a ref}; shift 2 ;;
        --out) out_dir=${2:?--out needs a directory}; shift 2 ;;
        --budgets) budgets_file=${2:?--budgets needs a file}; shift 2 ;;
        --compare-only) compare_only=${2:?--compare-only needs a measurements file}; shift 2 ;;
        -h | --help) usage ;;
        *) usage ;;
    esac
done

[[ -n $out_dir ]] || out_dir="$root/target/budgets"
mkdir -p "$out_dir"
# Build and benchmark steps redirect into this directory after
# changing into the scratch tree, so resolve it before any cd.
out_dir=$(cd "$out_dir" && pwd)

die() { echo "budget-check: $*" >&2; exit 2; }

render_md() {
    local report=$1 measurements=$2 outfile=$3
    local verdict base_commit cand_commit arch
    verdict=$(jq -r .verdict "$report")
    {
        echo "# Budget report"
        echo
        if [[ -n $measurements && -f $measurements ]]; then
            base_commit=$(jq -r '.base_commit // "unknown"' "$measurements")
            cand_commit=$(jq -r '.candidate_commit // "unknown"' "$measurements")
            arch=$(jq -r '.arch // "unknown"' "$measurements")
            echo "Base \`$base_commit\` against candidate \`$cand_commit\` on \`$arch\`."
            echo "Blocking verdicts use deterministic metrics only. Wall time is not gated."
            echo
        fi
        echo "Verdict: $verdict"
        echo
        echo "| Metric | Base | Candidate | Delta | Change | Budget | Verdict |"
        echo "|---|---|---|---|---|---|---|"
        # Build each line in jq. Bash IFS collapses consecutive tabs,
        # which would shift empty delta and pct fields into the wrong
        # columns on hash, upload and zero-baseline allocation rows.
        jq -r '.rows[] | "| \(.metric) | \(.base | if . == null then "" else tostring end) | \(.candidate | if . == null then "" else tostring end) | \(.delta | if . == null then "" else tostring end) | \(.pct | if . == null then "" else "\(.)%" end) | \(.budget) | \(.verdict) |"' "$report"
    } >"$outfile"
}

compare() {
    local measurements=$1
    local report="$out_dir/report.json"
    local md="$out_dir/report.md"
    jq -n --slurpfile budgets "$budgets_file" --slurpfile measurements "$measurements" \
        -f "$compare_jq" >"$report" || die "comparison failed"
    render_md "$report" "$measurements" "$md"
    cat "$md"
    local verdict
    verdict=$(jq -r .verdict "$report")
    case $verdict in
        ok | attention) return 0 ;;
        exceeded) return 1 ;;
        *) die "unknown verdict $verdict" ;;
    esac
}

if [[ -n $compare_only ]]; then
    command -v jq >/dev/null 2>&1 || die "jq is required"
    [[ -f $compare_only ]] || die "measurements file not found: $compare_only"
    [[ -f $budgets_file ]] || die "budgets file not found: $budgets_file"
    compare "$compare_only"
    exit $?
fi

[[ $(uname -s) == Linux ]] || die "the budget gate runs on Linux only"
for tool in git jq valgrind readelf stat; do
    command -v "$tool" >/dev/null 2>&1 || die "$tool is required"
done
[[ -f $budgets_file ]] || die "budgets file not found: $budgets_file"

native_iters=$(jq -r .native_iterations "$budgets_file")
cg_iters=$(jq -r .callgrind_iterations "$budgets_file")
mapfile -t modes < <(jq -r '.offscreen_modes[]' "$budgets_file")
mapfile -t cg_modes < <(jq -r '.callgrind_modes[]' "$budgets_file")
mapfile -t size_targets < <(jq -r '.size_targets[].id' "$budgets_file")

base_commit=$(git -C "$root" rev-parse --verify "${base_ref}^{commit}") ||
    die "base ref not found: $base_ref"
candidate_commit=$(git -C "$root" rev-parse HEAD)
if [[ -n $(git -C "$root" status --porcelain) ]]; then
    candidate_commit="$candidate_commit+dirty"
fi
arch=$(uname -m)
toolchain=$($cargo --version 2>/dev/null | head -1 || echo unknown)
# Incremental builds lay out code differently per build directory,
# which would move binary sizes on identical code. CI sets this too.
export CARGO_INCREMENTAL=0
# Pin codegen partitioning to one unit on both sides. Without it
# the unit count varied between sides on CI runners (4 units in
# the base rlib archive against 5 in the candidate one), which
# moved sizes and instruction counts on identical code.
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C codegen-units=1"

work="$out_dir/work"
mkdir -p "$work"
# Both sides build at this one path, sequentially, with a clean tree
# each time. Build paths and leftover target state must not be able
# to move sizes or instruction counts between base and candidate.
# Extract with fresh mtimes on both sides. With a persistent Cargo cache,
# archived timestamps can make the previous side's output appear current.
scratch="$root/target/budget-scratch"
cleanup() {
    rm -rf -- "$scratch"
}
trap cleanup EXIT

populate_candidate() {
    rm -rf -- "$scratch"
    mkdir -p "$scratch"
    tar -c --exclude=./.git --exclude=./target --exclude=./budget-artifact \
        -C "$root" . | tar -xm -C "$scratch" ||
        die "could not copy candidate tree"
}

populate_base() {
    rm -rf -- "$scratch"
    mkdir -p "$scratch"
    git -C "$root" archive "$base_commit" | tar -xm -C "$scratch" ||
        die "could not extract base tree at $base_commit"
}

build_side() {
    local dir=$1 label=$2
    local id args
    while IFS=$'\t' read -r id args; do
        echo "building $label $id"
        # Intentional word splitting: args come from budgets.json without spaces in values.
        # shellcheck disable=SC2086
        (cd "$dir" && $cargo build --locked --release $args --example "$id" \
            --message-format=json >"$out_dir/build-$label-$id.json" 2>"$out_dir/build-$label-$id.log") ||
            { tail -20 "$out_dir/build-$label-$id.log" >&2; die "build failed for $label $id"; }
    done < <(jq -r '.size_targets[] | [.id, (.args | join(" "))] | @tsv' "$budgets_file")
    local rlib_args
    rlib_args=$(jq -r '.rlib_args | join(" ")' "$budgets_file")
    # shellcheck disable=SC2086
    (cd "$dir" && $cargo build --locked --release $rlib_args --lib \
        --message-format=json >"$out_dir/build-$label-rlib.json" 2>"$out_dir/build-$label-rlib.log") ||
        { tail -20 "$out_dir/build-$label-rlib.log" >&2; die "build failed for $label rlib"; }
    jq -r 'select(.target.name == "risco") | .filenames[] | select(endswith(".rlib"))' \
        "$out_dir/build-$label-rlib.json" | head -1 >"$work/rlib-$label.path"
    [[ -s $work/rlib-$label.path ]] || die "could not locate rlib artifact for $label"
}

parse_offscreen_line() {
    # Prints "<fnv> <alloc_calls> <alloc_bytes>" or fails.
    sed -nE 's/.*fnv=([0-9a-f]+) alloc_calls=([0-9]+) alloc_bytes=([0-9]+).*/\1 \2 \3/p' \
        <<<"$1" | head -1
}

run_mode() {
    local label=$1 mode=$2
    local dir=$scratch bin out1 out2 fnv calls bytes
    bin="$dir/target/release/examples/offscreen-bench"
    out1=$($bin "$mode" "$native_iters") || die "offscreen-bench failed for $label $mode"
    out2=$($bin "$mode" "$native_iters") || die "offscreen-bench failed for $label $mode"
    [[ $out1 == "$out2" ]] ||
        die "nondeterministic native run for $label $mode: $out1 vs $out2"
    read -r fnv calls bytes <<<"$(parse_offscreen_line "$out1")"
    [[ -n $fnv && -n $calls && -n $bytes ]] || die "could not parse offscreen-bench output for $label $mode"
    jq -n --arg mode "$mode" --arg fnv "$fnv" --argjson calls "$calls" --argjson bytes "$bytes" \
        '{mode: $mode, fnv: $fnv, alloc_calls: $calls, alloc_bytes: $bytes}' \
        >"$work/$label-$mode.json"
}

run_cg_mode() {
    local label=$1 mode=$2
    local dir=$scratch bin cgfile stdout1 stdout2 totals1 totals2 parsed1
    bin="$dir/target/release/examples/offscreen-bench"
    cgfile="$work/cg-$label-$mode.out"
    stdout1=$(valgrind --tool=callgrind --callgrind-out-file="$cgfile" "$bin" "$mode" "$cg_iters" 2>/dev/null) ||
        die "callgrind run failed for $label $mode"
    totals1=$(awk '/^totals:/{print $2}' "$cgfile")
    stdout2=$(valgrind --tool=callgrind --callgrind-out-file="$cgfile.2" "$bin" "$mode" "$cg_iters" 2>/dev/null) ||
        die "callgrind run failed for $label $mode"
    totals2=$(awk '/^totals:/{print $2}' "$cgfile.2")
    [[ $stdout1 == "$stdout2" && $totals1 == "$totals2" && -n $totals1 ]] ||
        die "nondeterministic callgrind run for $label $mode"
    parsed1=$(parse_offscreen_line "$stdout1")
    [[ -n $parsed1 ]] || die "could not parse callgrind run output for $label $mode"
    local fnv calls bytes
    read -r fnv calls bytes <<<"$parsed1"
    jq --argjson instructions "$totals1" --arg cg_hash "$fnv" \
        '. + {instructions: $instructions, cg_hash: $cg_hash}' \
        "$work/$label-$mode.json" >"$work/$label-$mode.json.tmp" &&
        mv "$work/$label-$mode.json.tmp" "$work/$label-$mode.json"
}

measure_upload() {
    local label=$1 dir=$2
    local rows="$work/upload-$label.ndjson"
    : >"$rows"
    echo "measuring upload rows for $label"
    # A base older than the budget subset prints no rows for
    # RISCO_SCALE_BENCH=budget. Fall back to the full sweep, which
    # exists on every revision, and filter the same rows from it.
    local bench_mode log
    for bench_mode in budget 1; do
        log="$out_dir/scale-$label-$bench_mode.log"
        if ! (cd "$dir" && RISCO_SCALE_BENCH=$bench_mode $cargo test --locked --release --lib \
            platform::vulkan::frame::scale::scale_benchmark -- \
            --ignored --nocapture --test-threads=1 >"$log" 2>&1); then
            tail -20 "$log" >&2
            die "scale benchmark failed for $label"
        fi
        grep -E '^(equal|objects),' "$log" |
            while IFS=, read -r sweep pattern batches _ _ _ _ _ _ bytes full copies _; do
                jq -n --arg sweep "$sweep" --arg pattern "$pattern" --argjson batches "$batches" \
                    --argjson bytes "$bytes" --argjson full "$full" --argjson copies "$copies" \
                    '{sweep: $sweep, pattern: $pattern, batches: $batches,
                      bytes_per_frame: $bytes, full_uploads_per_frame: $full,
                      copy_writes_per_frame: $copies}' >>"$rows"
            done || true
        [[ -s $rows ]] && break
    done
    [[ -s $rows ]] || die "no upload rows measured for $label"
    jq -s . "$rows" >"$work/upload-$label.json"
}

measure_sizes() {
    local label=$1 dir=$2
    local sizes="$work/sizes-$label.json"
    echo '{}' >"$sizes"
    local id bin bytes text_hex text
    for id in "${size_targets[@]}"; do
        bin="$dir/target/release/examples/$id"
        [[ -f $bin ]] || die "missing binary $bin"
        bytes=$(stat -c%s "$bin")
        text_hex=$(readelf -S -W "$bin" | awk '$2 == ".text" {print $6; exit}')
        [[ -n $text_hex ]] || die "no .text section in $bin"
        text=$((16#$text_hex))
        jq --arg id "$id" --argjson bytes "$bytes" --argjson text "$text" \
            '. + {($id): {bytes: $bytes, text: $text}}' "$sizes" >"$sizes.tmp" &&
            mv "$sizes.tmp" "$sizes"
    done
    local rlib_path rlib_bytes
    rlib_path=$(cat "$work/rlib-$label.path")
    [[ -f $rlib_path ]] || die "missing rlib $rlib_path"
    rlib_bytes=$(stat -c%s "$rlib_path")
    echo "$rlib_bytes" >"$work/rlib-$label.bytes"
    # Keep the two binaries whose sizes gate hardest in the report
    # artifact. Comparing them section by section is how a future
    # size divergence gets diagnosed without another blind rerun.
    mkdir -p "$out_dir/diag-$label"
    cp "$dir/target/release/examples/offscreen-bench" "$out_dir/diag-$label/offscreen-bench"
    cp "$rlib_path" "$out_dir/diag-$label/librisco.rlib"
}

build_and_measure() {
    local label=$1
    local mode
    build_side "$scratch" "$label"
    for mode in "${modes[@]}"; do
        run_mode "$label" "$mode"
    done
    for mode in "${cg_modes[@]}"; do
        run_cg_mode "$label" "$mode"
    done
    measure_sizes "$label" "$scratch"
    measure_upload "$label" "$scratch"
}

populate_candidate
build_and_measure candidate
populate_base
build_and_measure base

side_json() {
    local label=$1
    local mode_files=()
    local mode
    for mode in "${modes[@]}"; do
        mode_files+=("$work/$label-$mode.json")
    done
    jq -s 'map({(.mode): del(.mode)}) | add' "${mode_files[@]}" >"$work/offscreen-$label.json"
    jq -n \
        --slurpfile offscreen "$work/offscreen-$label.json" \
        --slurpfile sizes "$work/sizes-$label.json" \
        --slurpfile upload "$work/upload-$label.json" \
        --argjson rlib_bytes "$(cat "$work/rlib-$label.bytes")" \
        '{offscreen: $offscreen[0], sizes: $sizes[0], rlib_bytes: $rlib_bytes, upload: $upload[0]}' \
        >"$work/side-$label.json"
}

side_json base
side_json candidate

measurements="$out_dir/measurements.json"
jq -n \
    --arg base_commit "$base_commit" \
    --arg candidate_commit "$candidate_commit" \
    --arg arch "$arch" \
    --arg toolchain "$toolchain" \
    --slurpfile base "$work/side-base.json" \
    --slurpfile candidate "$work/side-candidate.json" \
    '{base_commit: $base_commit, candidate_commit: $candidate_commit, arch: $arch,
      toolchain: $toolchain, base: $base[0], candidate: $candidate[0]}' \
    >"$measurements"

compare "$measurements"

# Compare paired deterministic measurements against tools/budgets.json.
# Input: --slurpfile budgets <budgets.json> --slurpfile measurements <measurements.json>
# Output: report JSON with per-metric rows and an overall verdict.
def pct($b; $c):
  if ($b | type) != "number" or ($c | type) != "number" or $b == 0 then null
  else ((($c - $b) / $b * 100) * 100 | round) / 100 end;

def pct_verdict($tol; $b; $c):
  if (($c | type) != "number") or (($b | type) != "number") then "exceeded"
  elif $b == 0 then (if ($c - $b) > $tol.min_delta then "exceeded" else "ok" end)
  elif ($c - $b) > $tol.min_delta and pct($b; $c) > $tol.block_pct then "exceeded"
  elif ($c - $b) > $tol.min_delta and pct($b; $c) > $tol.attention_pct then "attention"
  else "ok" end;

def hash_verdict($exemptions; $mode; $field; $bhash; $chash):
  if $bhash != null and $bhash == $chash then "ok"
  elif $chash != null and (
    [$exemptions[]
     | select(.mode == $mode and .[$field] == $chash
              and (.reason | type == "string" and length > 0))]
    | length > 0) then "ok"
  else "exceeded" end;

def make_row($metric; $kind; $base; $cand; $budget; $verdict):
  {
    metric: $metric,
    kind: $kind,
    base: $base,
    candidate: $cand,
    delta: (if ($base | type) == "number" and ($cand | type) == "number" then $cand - $base else null end),
    pct: (if ($base | type) == "number" and ($cand | type) == "number" then pct($base; $cand) else null end),
    budget: $budget,
    verdict: $verdict
  };

def num_row($metric; $kind; $base; $cand; $budget; $verdict):
  make_row($metric; $kind; $base; $cand; $budget; $verdict);

($budgets[0]) as $budgets
| ($measurements[0]) as $m
| ($m.base) as $base
| ($m.candidate) as $cand
| ($budgets.instructions) as $itol
| (($budgets.instructions.block_pct | tostring) + "% / " + ($budgets.instructions.min_delta | tostring) + " instr") as $ibudget
| ($budgets.sizes) as $stol
| (($budgets.sizes.block_pct | tostring) + "% / " + ($budgets.sizes.min_delta | tostring) + " bytes") as $sbudget
| [
    (
      $budgets.offscreen_modes[] as $mode
      | $base.offscreen[$mode] as $b
      | $cand.offscreen[$mode] as $c
      | [
          num_row(
            "offscreen.\($mode).hash"; "hash"; $b.fnv; $c.fnv;
            "equal to base";
            hash_verdict(($budgets.accepted_pixel_changes // []); $mode; "fnv"; $b.fnv; $c.fnv)
          ),
          num_row(
            "offscreen.\($mode).alloc_calls"; "allocations"; $b.alloc_calls; $c.alloc_calls;
            ("≤ " + ($budgets.allocations.max_calls | tostring) + " calls");
            (if ($c.alloc_calls | type) == "number" and $c.alloc_calls <= $budgets.allocations.max_calls then "ok" else "exceeded" end)
          ),
          num_row(
            "offscreen.\($mode).alloc_bytes"; "allocations"; $b.alloc_bytes; $c.alloc_bytes;
            ("≤ " + ($budgets.allocations.max_bytes | tostring) + " bytes");
            (if ($c.alloc_bytes | type) == "number" and $c.alloc_bytes <= $budgets.allocations.max_bytes then "ok" else "exceeded" end)
          )
        ]
    ),
    (
      $budgets.callgrind_modes[] as $mode
      | $base.offscreen[$mode] as $b
      | $cand.offscreen[$mode] as $c
      | [
          num_row(
            "offscreen.\($mode).instructions"; "instructions"; $b.instructions; $c.instructions;
            $ibudget;
            pct_verdict($itol; $b.instructions; $c.instructions)
          ),
          num_row(
            "offscreen.\($mode).cg_hash"; "hash"; $b.cg_hash; $c.cg_hash;
            "equal to base";
            hash_verdict(($budgets.accepted_pixel_changes // []); $mode; "cg_fnv"; $b.cg_hash; $c.cg_hash)
          )
        ]
    ),
    (
      $budgets.size_targets[].id as $id
      | $base.sizes[$id] as $b
      | $cand.sizes[$id] as $c
      | [
          num_row(
            "size.\($id).bytes"; "size"; $b.bytes; $c.bytes;
            $sbudget;
            pct_verdict($stol; $b.bytes; $c.bytes)
          ),
          num_row(
            "size.\($id).text"; "size"; $b.text; $c.text;
            $sbudget;
            pct_verdict($stol; $b.text; $c.text)
          )
        ]
    ),
    [
      num_row(
        "size.rlib.bytes"; "size"; $base.rlib_bytes; $cand.rlib_bytes;
        $sbudget;
        pct_verdict($stol; $base.rlib_bytes; $cand.rlib_bytes)
      )
    ],
    (
      $budgets.upload_rows[] as $want
      | ($base.upload // [] | map(select(.sweep == $want.sweep and .pattern == $want.pattern and .batches == $want.batches)) | .[0]) as $b
      | ($cand.upload // [] | map(select(.sweep == $want.sweep and .pattern == $want.pattern and .batches == $want.batches)) | .[0]) as $c
      | [
          make_row(
            "upload.\($want.sweep).\($want.pattern).\($want.batches)"; "upload";
            (if $b then "\($b.bytes_per_frame)/\($b.full_uploads_per_frame)/\($b.copy_writes_per_frame)" else null end);
            (if $c then "\($c.bytes_per_frame)/\($c.full_uploads_per_frame)/\($c.copy_writes_per_frame)" else null end);
            "\($want.bytes_per_frame)/\($want.full_uploads_per_frame)/\($want.copy_writes_per_frame)";
            (
              if $c != null and $b != null
                and $c.bytes_per_frame == $want.bytes_per_frame
                and $c.full_uploads_per_frame == $want.full_uploads_per_frame
                and $c.copy_writes_per_frame == $want.copy_writes_per_frame
                and $c.bytes_per_frame == $b.bytes_per_frame
                and $c.full_uploads_per_frame == $b.full_uploads_per_frame
                and $c.copy_writes_per_frame == $b.copy_writes_per_frame
              then "ok" else "exceeded" end
            )
          )
        ]
    )
  ]
| flatten
| {
    verdict: (
      if any(.verdict == "exceeded") then "exceeded"
      elif any(.verdict == "attention") then "attention"
      else "ok" end
    ),
    rows: .
  }

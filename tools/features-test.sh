#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo=${CARGO:-forge}

# One regression: alias/transitive features and a cycle must not leak
# into without(...) sets, and example discovery must follow them.
"$cargo" metadata --locked --no-deps --format-version 1 |
jq -er -L tools 'include "features";
  .packages[0].features += {ink: ["text"], brushes: ["ink"], painter: ["input"], x: ["y"], y: ["x", "window"]} |
  .packages[0].targets += [{kind: ["example"], crate_types: ["bin"], name: "future", "required-features": ["painter"]}] |
  .packages[0] |
  def absent($names): . as $set | all($names[]; . as $n | ($set | split(",") | index($n)) == null);
  (without(["text"]) | absent(["ink", "brushes"])) and
  (without(["window"]) | absent(["painter", "x", "y"])) and
  ([examples("vulkan") | select(.[0] == "future")] == [["future", "painter,vulkan"]])'

# Follow reverse edges until the set stops growing, even for cyclic aliases.
def dependents($names):
    .features as $graph |
    def grow:
        . as $set |
        . + [$graph | to_entries[] | select(.value - $set != .value) | .key] | unique;
    $names | until(. == grow; grow);

def without($names):
    ((.features | keys) - dependents($names) - ["default"]) | join(",");

def examples:
    .targets[] | select(.kind == ["example"] and .crate_types == ["bin"]) |
    (."required-features" // []) as $features |
    [.name, ($features | join(","))];

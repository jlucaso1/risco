# Sunward

## Play Sunward

[Sunward](../examples/sunward/main.rs) is a third-person game. Collect six turquoise shards, avoid the red sentries and return to the gold gate. You have three hearts. The radar rotates with the camera. The white marker points along the character's heading.

```sh
cargo run --locked --release --features app --example sunward
```

| Action | Controls |
|---|---|
| Play, resume or retry | Click the button or press Enter |
| Move relative to the camera | W, A, S, D |
| Orbit and tilt | Drag with the right mouse button. Q and E also turn the camera. |
| Zoom | Mouse wheel |
| Dash in the current direction | Space or left click. The meter refills in 1.6 seconds. |
| Pause | P or the pause button. Losing keyboard focus also pauses the game. |
| Exit | Escape |

The [simulation](../examples/sunward/sim.rs) runs at 120 ticks per second and owns collision, pursuit, health and pickups. The [environment](../examples/sunward/art.rs) uses indexed terrain and repeated mesh instances. The [HUD](../examples/sunward/ui.rs) retains panels and labels apart from moving markers. The game uses only public drawing and input APIs.

Run the separate replay example to run a deterministic route and exit:

```sh
cargo run --locked --release --features app --example sunward-replay
```

Replay runs a deterministic route over two ticks per redraw and exits nonzero if the route does not complete. It prints a legacy per-frame summary (`build_us` for simulation and geometry together, `present_us` for presentation), then cold, warmup and measured distributions under a `sunward-replay-v1` row. Window waits and asset construction stay outside both timers. Use GPU timestamps to measure GPU execution.

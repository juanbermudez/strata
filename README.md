# STRATA

A Rust game engine for simulations that must play out the same way every time.

STRATA gives you a deterministic 3D simulation core, rollback multiplayer, a `wgpu` renderer and command-line tools that people and AI agents can both drive. It has no game in it: you bring the rules, art and levels.

It is early software at version 0.1. The API changes without notice, and the crates are not on crates.io.

## What is in it

- **Deterministic simulation.** A copy-on-write world with snapshots, state hashes and replay tapes. The simulation crates are `no_std` and also build for WebAssembly.
- **Rollback networking.** Compact inputs, prediction and replay, late join, and a relay server over UDP, WebSocket and WebTransport.
- **Rendering.** Physically based materials, clustered lights and decals, meshlet culling, global illumination, volumetric clouds, water and GPU particles on Metal, Vulkan and DirectX 12, with a WebGPU build for browsers.
- **Animation.** World-space foot placement for walking machines and creatures, analytic inverse kinematics, blend trees and inertialized transitions.
- **Sandboxed scripts.** A WebAssembly interpreter with a fuel limit, whose state can be rolled back.
- **Agent tools.** An MCP server that lets an AI agent inspect a world, change a scene, run a test and render a frame.

Rigid bodies move and collide but do not rotate yet.

## Try it

You need a current stable Rust toolchain. On Linux, also install the ALSA headers (`libasound2-dev`).

```sh
git clone https://github.com/juanbermudez/strata.git
cd strata

# Create a project bundle and check it
cargo run -p strata-cli --bin strata -- init ../my-project
cargo run -p strata-cli --bin strata -- pack --lint ../my-project

# Render a scene to an image. This needs a GPU.
cargo run --release -p strata-cli --bin strata -- lookdev --out lookdev.png

# List every command
cargo run -p strata-cli --bin strata -- --help
```

Build output goes to `.strata-build`, next to the repository, so projects beside it can share compiled code.

To use the engine from your own project, add the crates you need:

```toml
[dependencies]
strata-core = { git = "https://github.com/juanbermudez/strata.git" }
strata-physics = { git = "https://github.com/juanbermudez/strata.git" }
```

On macOS, also copy the `[patch.crates-io]` entry for `block` from [Cargo.toml](Cargo.toml) and point it at this repository. Cargo applies patches only from the top-level project.

## Crates

**Simulation, `no_std`**

| Crate | What it does |
| --- | --- |
| `strata-core` | Math, random numbers, hashing, inputs and the pose and event buffers |
| `strata-physics` | Terrain, sweeps, rigid bodies, character movement, cables, debris and heat |
| `strata-ik` | Foot placement, gaits and leg inverse kinematics |
| `strata-anim` | Skeletons, clips, blend spaces and state machines |
| `strata-world` | The world, snapshots, scene edits, behaviors and replays |
| `strata-net` | Wire formats and rollback sessions |
| `strata-guest` | The sandboxed WebAssembly interpreter |
| `strata-mind` | AI decisions with byte budgets and a fallback, recorded for replay |
| `strata-observe` | Diagnostics, scene checks, profiling and automated playtests |
| `strata-ui` | Interface layout, focus, hit testing and accessibility |
| `strata-spec` | Validated, versioned data files |
| `strata-asset` | The mesh container, compression and rig checks |

**Hosts and tools, `std`**

| Crate | What it does |
| --- | --- |
| `strata-render` | The `wgpu 24` renderer |
| `strata-app` | Windows, input, audio and the browser host |
| `strata-server` | The input relay, browser gateway and ledger |
| `strata-edge-quic` | HTTP/3 and WebTransport endpoints |
| `strata-server-shell` | A server binary built from those parts |
| `strata-cli` | The `strata` command, asset cooking, look development and the MCP server |

## Check a change

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The rendering tests need a working GPU. `frame_gpu_benchmark_produces_positive_samples` can fail on some Macs because the GPU returns timestamps out of order.

To compare the simulation between two machines, run the same seeds on each and compare the reports:

```sh
strata determinism run --seeds 1000 --start-seed 1 --ticks 120 --backend metal --out a.json
strata determinism compare --left a.json --right b.json
```

A mismatch names the first seed, tick and column that differ.

## License

STRATA is available under either the [MIT](LICENSE-MIT) or the [Apache 2.0](LICENSE-APACHE) license, at your choice. The bundled fonts use the [SIL Open Font License](crates/strata-app/assets/fonts/LICENSE-OFL.txt), and `vendor/block` is a patched copy of an MIT crate. The [license report](docs/release/LICENSE-REPORT.md) lists the dependencies.

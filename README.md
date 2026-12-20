# STRATA

STRATA is an open-source (`MIT OR Apache-2.0`) Rust workspace for agent-first deterministic simulation, rollback input-relay multiplayer, edge transport, and native `wgpu 24` rendering. Eleven of its seventeen active crates (`strata-core`, `strata-physics`, `strata-ik`, `strata-spec`, `strata-net`, `strata-world`, `strata-observe`, `strata-anim`, `strata-guest`, `strata-mind`, and `strata-ui`) run on native targets and bare WebAssembly (`#![no_std] + alloc`, `wasm32-unknown-unknown`). The remaining six `std` crates own graphics, desktop hosting, networking, QUIC/WebTransport edge endpoints, server shell orchestration, and CLI tooling.

| Crate | Target | Public contracts |
| --- | --- | --- |
| strata-core | `no_std` / `wasm32` | Scalar math, dimension markers, PCG, occupancy, damage slots, input and bounded pose/event buffers |
| strata-physics | `no_std` / `wasm32` | Terrain samples, swept contacts, 3D rigid bodies and triggers, diagnostic character motor with millimeter gap witnesses, cable forces and debris |
| strata-ik | `no_std` / `wasm32` | Persistent world-space foot contacts, multi-leg layouts and analytical two-link solutions |
| strata-spec | `no_std` / `wasm32` | Typed JSON, versioned records, validation and content digests |
| strata-net | `no_std` / `wasm32` | Explicit little-endian wire v1/v2, 3x redundant input datagrams, room bundles, session keys/tickets, compact input/state codecs, digest votes and deterministic rollback sessions |
| strata-world | `no_std` / `wasm32` | 64-row copy-on-write paged deterministic ECS, delta snapshots, 7-op atomic scene patching and revision history, forward-jump behavior VM, 12-byte terminal input fate ledger, millimeter jump traces, hierarchical tags/smart objects and keyframed replay tapes (`ReplayTape::seek`, `ReplayTape::seek_with_stats`, `ReplayTape::seek_from`) |
| strata-observe | `no_std` / `wasm32` | Diagnostic code catalog (`explain_code`), static scene and UI critics, headless goal playtester with causal blame, stamped history and delta queries, deterministic tick profiler and multi-thread swarm runner |
| strata-anim | `no_std` / `wasm32` | Skeletons and bone sockets, skinning palettes, keyframe clips with tick-exact events, 1D blend spaces, masked layers and inertialized state machines |
| strata-guest | `no_std` / `wasm32` | Fuel-metered WebAssembly v1 decoder and interpreter with strict memory bounds, host imports, snapshot/restore, signed module allowlists and an in-process module builder |
| strata-mind | `no_std` / `wasm32` | Token-budgeted perception, validated model proposals, integer utility fallback, replay-safe external decision events and content-addressed `sha256` parameter-table lookup adapters (`strata-mind::adapter`: `CalibrationAdapterTable`, `AdapterLookupPolicy`) |
| strata-ui | `no_std` / `wasm32` | Headless deterministic UI behavior primitives, semantic design tokens, hit testing, focus navigation, contrast linter and radial callout layout |
| strata-render | `std` | Borrowed triangle frames, affine instances, embedded GLB geometry, 3,456-froxel clustered lighting for up to 4,096 point/spot lights and 4,096 projected decals, meshlet LOD DAG with two-phase Hi-Z culling, radiance-cascade GI, volumetric clouds, GPU particles, a closed-loop dynamic resolution governor and sRGB readback |
| strata-app | `std` | Window and headless hosts, endpoint guards, SVG rasterization and audio mixing |
| strata-server | `std` | Server configuration, preallocated 5,120-seat pure input relay with quorum hash checking, edge AOI/simulcast fanout, WebSocket and WebTransport browser gateway, UDP v2, migrations and an atomic double-entry journal |
| strata-edge-quic | `std` | HTTP/3 and WebTransport QUIC edge transport endpoints, varint/datagram capsule framing, ALPN `h3` settings and session ticket admission over `quinn` and `rustls` |
| strata-server-shell | `std` | Composable server shell binary supporting `rollback` and `server` authority modes, `direct` and `edge` transports, keyframe snapshots (`SSK1`), signed guest bay loading and edge simulcast fanout |
| strata-cli | `std` | Bundle initialization and linting, deterministic fixture verification, `strata determinism run|compare`, native preview, `ui-lab`, `vfx-lab`, `lookdev`, the agent MCP server (`strata mcp`, `strata tool`: 12 core tools plus lazy `profile`, `ui`, `render`, `net`, `anim`, `guest` and `mind` toolsets) and `strata relay-bench` |

## Verification & Determinism Harness

Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`. On macOS the offscreen test requires a Metal adapter. Build products go into the sibling `.strata-build` directory. Use `cargo run -p strata-cli -- init <directory>` to create a bundle and `cargo run -p strata-cli -- pack --lint <directory>` to validate it.

Cross-backend simulation determinism is checked by `strata determinism`:

```bash
strata determinism run --seeds 1000 --start-seed 1 --ticks 120 --backend metal --out determinism-metal.json
strata determinism compare --left determinism-metal.json --right determinism-vulkan.json --json
```

The command records per-tick column hashes (`world_hash`, `rng_hash`, `motion_hash`, `entity_hash`, `event_hash`) and reports `first_divergent_seed`, `first_divergent_tick`, and `first_divergent_column` on any mismatch. The GitHub Actions workflow `.github/workflows/determinism.yml` runs the 1,000-seed matrix across `metal`, `dx12`, `vulkan`, and `webgpu-wasm` and compares every backend report against `metal`.

## Replay Seeking & Calibration Adapters

- `strata_world::ReplayTape::seek_with_stats(tick)` restores the nearest preceding keyframe via binary search, verifies every recorded hash up to `tick`, and returns `(World, SeekStats)` (`target_tick`, `keyframe_tick`, `keyframe_index`, `replayed_ticks`). `ReplayTape::seek_from(current, tick)` steps forward in place without cloning a keyframe snapshot when `current` is already in `[nearest_keyframe_tick(tick), tick]` with a matching recorded hash.
- `strata_mind::adapter` provides deterministic, `#![no_std]` content-addressed parameter tables (`CalibrationAdapterTable`) verified with constant-time `sha256` digest checks and evaluated through `AdapterLookupPolicy` over `UtilityFallbackPolicy` without calling external models during simulation or replay.

## Frame Pipeline

The frame pipeline uses WGSL entry points `vs` and `fs`. Group 0 binding 0 holds a column-major camera matrix, group 1 is reserved for materials and group 2 binding 0 holds the contiguous array of 80-byte affine instances. Each transform stores three rows followed by two metadata vectors. Group 3 is reserved for pass-local resources.

## Licensing & Vendored Source

STRATA is dual-licensed under `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`). See `docs/release/LICENSE-REPORT.md` and `docs/release/RELEASE-AUDIT.md` for the dependency license inventory and open-source release audit.

The Metal backend pins the published `block` 0.1.6 source in `vendor/block` with a local FFI compatibility fix for Rust 1.99.1. The external stack-block class symbol is addressed through an opaque byte, and foreign functions explicitly use the C ABI. The upstream crate declares the MIT license.

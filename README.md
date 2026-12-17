# STRATA

STRATA is an open-source (`MIT OR Apache-2.0`) Rust workspace for agent-first deterministic simulation, rollback input-relay multiplayer and native `wgpu 24` rendering. Ten of its fourteen crates (`strata-core`, `strata-physics`, `strata-ik`, `strata-spec`, `strata-net`, `strata-world`, `strata-observe`, `strata-anim`, `strata-guest` and `strata-mind`) run on native targets and bare WebAssembly (`#![no_std] + alloc`). The renderer, desktop host and server own graphics, media and network devices.

| Crate | Public contracts |
| --- | --- |
| strata-core | Scalar math, dimension markers, PCG, occupancy, damage slots, input and bounded pose/event buffers |
| strata-physics | Terrain samples, swept contacts, 3D rigid bodies and triggers, diagnostic character motor with millimeter gap witnesses, cable forces and debris |
| strata-ik | Persistent world-space foot contacts, multi-leg layouts and analytical two-link solutions |
| strata-spec | Typed JSON, versioned records, validation and content digests |
| strata-net | Explicit little-endian wire v1, 3x redundant input datagrams, room bundles, digest votes and deterministic rollback sessions |
| strata-world | 64-row copy-on-write paged deterministic ECS, 7-op atomic scene patching and revision history, forward-jump behavior VM, 12-byte terminal input fate ledger, millimeter jump traces and keyframed replay tapes |
| strata-observe | Diagnostic code catalog (`explain_code`), static scene and UI critics, headless goal playtester with causal blame, stamped history and delta queries, deterministic tick profiler and multi-thread swarm runner |
| strata-anim | Skeletons and bone sockets, skinning palettes, keyframe clips with tick-exact events, 1D blend spaces, masked layers and inertialized state machines |
| strata-guest | Fuel-metered WebAssembly v1 decoder and interpreter with strict memory bounds, host imports, snapshot/restore and an in-process module builder |
| strata-mind | Token-budgeted perception, validated model proposals, integer utility fallback and replay-safe external decision events |
| strata-render | Borrowed triangle frames, affine instances, embedded GLB geometry, 3,456-froxel clustered lighting for up to 4,096 point/spot lights and 4,096 projected decals, meshlet LOD DAG with two-phase Hi-Z culling, radiance-cascade GI, volumetric clouds, GPU particles, a closed-loop dynamic resolution governor and sRGB readback |
| strata-app | Window and headless hosts, endpoint guards, SVG rasterization and audio mixing |
| strata-server | Server configuration, preallocated 5,120-seat pure input relay with quorum hash checking, WebSocket and WebTransport browser gateway, migrations and an atomic double-entry journal |
| strata-cli | Bundle initialization and linting, deterministic fixture verification, native preview, the agent MCP server (`strata mcp`, `strata tool`: 12 core tools plus lazy `profile`, `ui`, `render`, `net`, `anim`, `guest` and `mind` toolsets) and `strata relay-bench` |

Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`. On macOS the offscreen test requires a Metal adapter. Build products go into the sibling `.strata-build` directory. Use `cargo run -p strata-cli -- init <directory>` to create a bundle and `cargo run -p strata-cli -- pack --lint <directory>` to validate it.

The frame pipeline uses WGSL entry points `vs` and `fs`. Group 0 binding 0 holds a column-major camera matrix, group 1 is reserved for materials and group 2 binding 0 holds the contiguous array of 80-byte affine instances. Each transform stores three rows followed by two metadata vectors. Group 3 is reserved for pass-local resources.

The Metal backend pins the published `block` 0.1.6 source with a local FFI compatibility fix for Rust 1.99.1. The external stack-block class symbol is addressed through an opaque byte, and foreign functions explicitly use the C ABI. The upstream crate declares the MIT license.

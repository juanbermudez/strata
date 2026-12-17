# STRATA

STRATA is a Rust workspace for deterministic simulation and native rendering. The core, physics, IK and specification crates run on native targets and bare WebAssembly. The renderer and desktop host own graphics and media devices.

| Crate | Public contracts |
| --- | --- |
| strata-core | Scalar math, dimension markers, PCG, occupancy, damage slots, input and bounded pose/event buffers |
| strata-physics | Terrain samples, swept contacts, occupancy traversal, cable forces and debris |
| strata-ik | Persistent world-space foot contacts, multi-leg layouts and analytical two-link solutions |
| strata-spec | Typed JSON, versioned records, validation and content digests |
| strata-render | Borrowed triangle frames, affine instances, embedded GLB geometry and sRGB readback |
| strata-app | Window and headless hosts, endpoint guards, SVG rasterization and audio mixing |
| strata-server | Server configuration, migrations and an atomic double-entry journal |
| strata-cli | Bundle initialization and linting, deterministic fixture verification, native preview, the agent MCP server (`strata mcp`, `strata tool`) and `strata relay-bench` |

Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`. On macOS the offscreen test requires a Metal adapter. Build products go into the sibling `.strata-build` directory. Use `cargo run -p strata-cli -- init <directory>` to create a bundle and `cargo run -p strata-cli -- pack --lint <directory>` to validate it.

The frame pipeline uses WGSL entry points `vs` and `fs`. Group 0 binding 0 holds a column-major camera matrix, group 1 is reserved for materials and group 2 binding 0 holds the contiguous array of 80-byte affine instances. Each transform stores three rows followed by two metadata vectors. Group 3 is reserved for pass-local resources.

The Metal backend pins the published `block` 0.1.6 source with a local FFI compatibility fix for Rust 1.99.1. The external stack-block class symbol is addressed through an opaque byte, and foreign functions explicitly use the C ABI. The upstream crate declares the MIT license.

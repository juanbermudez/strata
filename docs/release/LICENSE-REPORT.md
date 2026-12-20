# STRATA Dependency License Report

- **Base commit**: `1debfbed6dd0270690b618b5901f0640aa695f81` (tree `134858806106e1f7c6f4a6db42510ec3d4778855`)
- **Workspace license**: `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`)
- **Workspace crates**: 17 (all `MIT OR Apache-2.0`)
- **External dependencies (`cargo metadata --format-version 1 --locked --offline --filter-platform aarch64-apple-darwin`)**: 227
- **Total unique packages in `Cargo.lock`**: 399 (17 workspace + 382 external across all target platforms)
- **Additional `Cargo.lock` external crates inspected from local registry cache**: 70
- **Uncached non-darwin target-only crates in `Cargo.lock` (offline cache absent)**: 85

## Compliance Summary

| Check | `aarch64-apple-darwin` (227) | Cached Non-Darwin (70) | Status |
| --- | ---: | ---: | --- |
| Strong copyleft (`GPL`, `AGPL`, `SSPL`, `LGPL`) | 0 | 0 | PASS |
| Weak file-level copyleft (`MPL-2.0`) | 4 | 0 | REVIEW (permissible linking) |
| Unknown / missing license field | 0 | 0 | PASS |

### Notes

- **`MPL-2.0` weak copyleft (4 transitive crates)**: `symphonia`, `symphonia-bundle-mp3`, `symphonia-core`, and `symphonia-metadata` (all `0.5.5`), pulled in transitively by `rodio 0.20.1` (`symphonia-mp3` feature). `MPL-2.0` is file-level weak copyleft: unmodified upstream crates may be linked into `MIT OR Apache-2.0` binaries without relicensing STRATA code, provided any modifications made to those `MPL-2.0` files remain under `MPL-2.0`.
- **Vendored source**: `block 0.1.6` is vendored in `vendor/block` (`MIT`) with a local FFI compatibility patch for Rust 1.99.1.
- **Offline lockfile caveat**: Full unfiltered `cargo metadata --format-version 1 --locked --offline` halted on `android-activity v0.6.1` because 85 non-darwin target-only crates are not present in the local offline Cargo registry cache. All 227 darwin crates plus 70 cached non-darwin crates (297 total external crates) were verified directly; the remaining 85 uncached lockfile entries are listed at the end of this report for completeness and should be re-checked with network-enabled `cargo metadata --format-version 1 --locked` prior to publishing cross-platform binaries.

## License Distribution (`aarch64-apple-darwin`, 227 external crates)

| SPDX License Expression | Count |
| --- | ---: |
| `MIT OR Apache-2.0` | 105 |
| `MIT` | 40 |
| `Apache-2.0 OR MIT` | 15 |
| `MIT/Apache-2.0` | 12 |
| `Apache-2.0` | 8 |
| `MIT OR Apache-2.0 OR Zlib` | 6 |
| `Unlicense OR MIT` | 5 |
| `BSD-3-Clause` | 4 |
| `Zlib` | 4 |
| `MPL-2.0` | 4 |
| `Zlib OR Apache-2.0 OR MIT` | 3 |
| `Apache-2.0/MIT` | 3 |
| `ISC` | 3 |
| `MIT OR Zlib OR Apache-2.0` | 2 |
| `BSD-3-Clause OR Apache-2.0` | 2 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 2 |
| `0BSD OR MIT OR Apache-2.0` | 1 |
| `BSD-2-Clause` | 1 |
| `Apache-2.0 AND MIT` | 1 |
| `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 1 |
| `CC0-1.0` | 1 |
| `BSD-2-Clause OR MIT OR Apache-2.0` | 1 |
| `Apache-2.0 AND ISC` | 1 |
| `Apache-2.0 OR ISC OR MIT` | 1 |
| `Apache-2.0 OR BSL-1.0` | 1 |

## Workspace Crates (17)

| Crate | Version | License |
| --- | --- | --- |
| `strata-anim` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-app` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-cli` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-core` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-edge-quic` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-guest` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-ik` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-mind` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-net` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-observe` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-physics` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-render` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-server` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-server-shell` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-spec` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-ui` | `0.1.0` | `MIT OR Apache-2.0` |
| `strata-world` | `0.1.0` | `MIT OR Apache-2.0` |

## Full External Dependency Table (`aarch64-apple-darwin`, 227 crates)

| Crate | Version | License | Source |
| --- | --- | --- | --- |
| `ab_glyph` | `0.2.32` | `Apache-2.0` | crates.io |
| `ab_glyph_rasterizer` | `0.1.10` | `Apache-2.0` | crates.io |
| `adler2` | `2.0.1` | `0BSD OR MIT OR Apache-2.0` | crates.io |
| `aho-corasick` | `1.1.5` | `Unlicense OR MIT` | crates.io |
| `arrayref` | `0.3.9` | `BSD-2-Clause` | crates.io |
| `arrayvec` | `0.7.9` | `MIT OR Apache-2.0` | crates.io |
| `ash` | `0.38.0+1.3.281` | `MIT OR Apache-2.0` | crates.io |
| `autocfg` | `1.5.1` | `Apache-2.0 OR MIT` | crates.io |
| `base64` | `0.22.1` | `MIT OR Apache-2.0` | crates.io |
| `bindgen` | `0.72.1` | `BSD-3-Clause` | crates.io |
| `bit-set` | `0.8.0` | `Apache-2.0 OR MIT` | crates.io |
| `bit-vec` | `0.8.0` | `Apache-2.0 OR MIT` | crates.io |
| `bitflags` | `1.3.2` | `MIT/Apache-2.0` | crates.io |
| `bitflags` | `2.13.2` | `MIT OR Apache-2.0` | crates.io |
| `block` | `0.1.6` | `MIT` | path (`vendor/block`) |
| `block2` | `0.5.1` | `MIT` | crates.io |
| `bytemuck` | `1.23.2` | `Zlib OR Apache-2.0 OR MIT` | crates.io |
| `bytemuck_derive` | `1.12.1` | `Zlib OR Apache-2.0 OR MIT` | crates.io |
| `byteorder` | `1.5.1` | `Unlicense OR MIT` | crates.io |
| `byteorder-lite` | `0.1.0` | `Unlicense OR MIT` | crates.io |
| `bytes` | `1.12.2` | `MIT` | crates.io |
| `cc` | `1.13.0` | `MIT OR Apache-2.0` | crates.io |
| `cexpr` | `0.6.0` | `Apache-2.0/MIT` | crates.io |
| `cfg-if` | `1.0.5` | `MIT OR Apache-2.0` | crates.io |
| `cfg_aliases` | `0.2.2` | `MIT` | crates.io |
| `chacha20` | `0.10.2` | `MIT OR Apache-2.0` | crates.io |
| `clang-sys` | `1.9.1` | `Apache-2.0` | crates.io |
| `codespan-reporting` | `0.11.1` | `Apache-2.0` | crates.io |
| `color_quant` | `1.1.0` | `MIT` | crates.io |
| `core-foundation` | `0.10.1` | `MIT OR Apache-2.0` | crates.io |
| `core-foundation` | `0.9.4` | `MIT OR Apache-2.0` | crates.io |
| `core-foundation-sys` | `0.8.7` | `MIT OR Apache-2.0` | crates.io |
| `core-graphics` | `0.23.2` | `MIT OR Apache-2.0` | crates.io |
| `core-graphics-types` | `0.1.3` | `MIT OR Apache-2.0` | crates.io |
| `core_maths` | `0.1.1` | `MIT` | crates.io |
| `coreaudio-rs` | `0.11.3` | `MIT/Apache-2.0` | crates.io |
| `coreaudio-sys` | `0.2.18` | `MIT` | crates.io |
| `cpal` | `0.15.3` | `Apache-2.0` | crates.io |
| `crc32fast` | `1.5.6` | `MIT OR Apache-2.0` | crates.io |
| `cursor-icon` | `1.2.0` | `MIT OR Apache-2.0 OR Zlib` | crates.io |
| `dasp_sample` | `0.11.0` | `MIT OR Apache-2.0` | crates.io |
| `data-url` | `0.3.2` | `MIT OR Apache-2.0` | crates.io |
| `dispatch` | `0.2.0` | `MIT` | crates.io |
| `document-features` | `0.2.12` | `MIT OR Apache-2.0` | crates.io |
| `dpi` | `0.1.2` | `Apache-2.0 AND MIT` | crates.io |
| `either` | `1.19.0` | `MIT OR Apache-2.0` | crates.io |
| `encoding_rs` | `0.8.44` | `(Apache-2.0 OR MIT) AND BSD-3-Clause` | crates.io |
| `equivalent` | `1.0.3` | `Apache-2.0 OR MIT` | crates.io |
| `euclid` | `0.22.14` | `MIT OR Apache-2.0` | crates.io |
| `fastbloom` | `0.17.0` | `MIT OR Apache-2.0` | crates.io |
| `fdeflate` | `0.3.7` | `MIT OR Apache-2.0` | crates.io |
| `find-msvc-tools` | `0.1.17` | `MIT OR Apache-2.0` | crates.io |
| `flate2` | `1.1.11` | `MIT OR Apache-2.0` | crates.io |
| `float-cmp` | `0.9.0` | `MIT` | crates.io |
| `foldhash` | `0.1.5` | `Zlib` | crates.io |
| `foldhash` | `0.2.0` | `Zlib` | crates.io |
| `fontdb` | `0.23.0` | `MIT` | crates.io |
| `foreign-types` | `0.5.0` | `MIT/Apache-2.0` | crates.io |
| `foreign-types-macros` | `0.2.4` | `MIT/Apache-2.0` | crates.io |
| `foreign-types-shared` | `0.3.1` | `MIT/Apache-2.0` | crates.io |
| `getrandom` | `0.2.17` | `MIT OR Apache-2.0` | crates.io |
| `getrandom` | `0.4.4` | `MIT OR Apache-2.0` | crates.io |
| `gif` | `0.13.3` | `MIT OR Apache-2.0` | crates.io |
| `glam` | `0.30.9` | `MIT OR Apache-2.0` | crates.io |
| `glob` | `0.3.4` | `MIT OR Apache-2.0` | crates.io |
| `glow` | `0.16.0` | `MIT OR Apache-2.0 OR Zlib` | crates.io |
| `gltf` | `1.4.1` | `MIT OR Apache-2.0` | crates.io |
| `gltf-derive` | `1.4.1` | `MIT OR Apache-2.0` | crates.io |
| `gltf-json` | `1.4.1` | `MIT OR Apache-2.0` | crates.io |
| `gpu-alloc` | `0.6.2` | `MIT OR Apache-2.0` | crates.io |
| `gpu-alloc-types` | `0.3.1` | `MIT OR Apache-2.0` | crates.io |
| `gpu-descriptor` | `0.3.2` | `MIT OR Apache-2.0` | crates.io |
| `gpu-descriptor-types` | `0.2.0` | `MIT OR Apache-2.0` | crates.io |
| `hashbrown` | `0.15.5` | `MIT OR Apache-2.0` | crates.io |
| `hashbrown` | `0.17.2` | `MIT OR Apache-2.0` | crates.io |
| `heck` | `0.5.0` | `MIT OR Apache-2.0` | crates.io |
| `hexf-parse` | `0.2.1` | `CC0-1.0` | crates.io |
| `image` | `0.25.8` | `MIT OR Apache-2.0` | crates.io |
| `image-webp` | `0.2.5` | `MIT OR Apache-2.0` | crates.io |
| `imagesize` | `0.13.0` | `MIT` | crates.io |
| `indexmap` | `2.14.2` | `Apache-2.0 OR MIT` | crates.io |
| `inflections` | `1.1.1` | `MIT` | crates.io |
| `itertools` | `0.13.0` | `MIT OR Apache-2.0` | crates.io |
| `itoa` | `1.0.19` | `MIT OR Apache-2.0` | crates.io |
| `jobserver` | `0.1.35` | `MIT OR Apache-2.0` | crates.io |
| `khronos-egl` | `6.0.0` | `MIT/Apache-2.0` | crates.io |
| `kurbo` | `0.11.3` | `Apache-2.0 OR MIT` | crates.io |
| `lazy_static` | `1.5.1` | `MIT OR Apache-2.0` | crates.io |
| `libc` | `0.2.191` | `MIT OR Apache-2.0` | crates.io |
| `libloading` | `0.8.9` | `ISC` | crates.io |
| `libm` | `0.2.16` | `MIT` | crates.io |
| `litrs` | `1.1.0` | `MIT OR Apache-2.0` | crates.io |
| `lock_api` | `0.4.14` | `MIT OR Apache-2.0` | crates.io |
| `log` | `0.4.35` | `MIT OR Apache-2.0` | crates.io |
| `lru-slab` | `0.1.3` | `MIT OR Apache-2.0 OR Zlib` | crates.io |
| `mach2` | `0.4.3` | `BSD-2-Clause OR MIT OR Apache-2.0` | crates.io |
| `malloc_buf` | `0.0.6` | `MIT` | crates.io |
| `memchr` | `2.8.4` | `Unlicense OR MIT` | crates.io |
| `memmap2` | `0.9.12` | `MIT OR Apache-2.0` | crates.io |
| `metal` | `0.31.0` | `MIT OR Apache-2.0` | crates.io |
| `minimal-lexical` | `0.2.1` | `MIT/Apache-2.0` | crates.io |
| `miniz_oxide` | `0.8.9` | `MIT OR Zlib OR Apache-2.0` | crates.io |
| `miniz_oxide` | `0.9.1` | `MIT OR Zlib OR Apache-2.0` | crates.io |
| `mio` | `1.2.6` | `MIT` | crates.io |
| `moxcms` | `0.7.11` | `BSD-3-Clause OR Apache-2.0` | crates.io |
| `multiversion_no_op` | `1.0.0` | `Apache-2.0 OR MIT` | crates.io |
| `naga` | `24.0.0` | `MIT OR Apache-2.0` | crates.io |
| `nom` | `7.1.3` | `MIT` | crates.io |
| `num-traits` | `0.2.19` | `MIT OR Apache-2.0` | crates.io |
| `objc` | `0.2.7` | `MIT` | crates.io |
| `objc-sys` | `0.3.5` | `MIT` | crates.io |
| `objc2` | `0.5.3` | `MIT` | crates.io |
| `objc2-app-kit` | `0.2.2` | `MIT` | crates.io |
| `objc2-core-data` | `0.2.2` | `MIT` | crates.io |
| `objc2-core-image` | `0.2.2` | `MIT` | crates.io |
| `objc2-encode` | `4.1.0` | `MIT` | crates.io |
| `objc2-foundation` | `0.2.2` | `MIT` | crates.io |
| `objc2-metal` | `0.2.2` | `MIT` | crates.io |
| `objc2-quartz-core` | `0.2.2` | `MIT` | crates.io |
| `once_cell` | `1.21.4` | `MIT OR Apache-2.0` | crates.io |
| `ordered-float` | `4.6.0` | `MIT` | crates.io |
| `owned_ttf_parser` | `0.25.1` | `Apache-2.0` | crates.io |
| `parking_lot` | `0.12.5` | `MIT OR Apache-2.0` | crates.io |
| `parking_lot_core` | `0.9.12` | `MIT OR Apache-2.0` | crates.io |
| `paste` | `1.0.15` | `MIT OR Apache-2.0` | crates.io |
| `pico-args` | `0.5.0` | `MIT` | crates.io |
| `pin-project-lite` | `0.2.19` | `Apache-2.0 OR MIT` | crates.io |
| `pkg-config` | `0.3.34` | `MIT OR Apache-2.0` | crates.io |
| `png` | `0.17.16` | `MIT OR Apache-2.0` | crates.io |
| `png` | `0.18.1` | `MIT OR Apache-2.0` | crates.io |
| `pollster` | `0.4.0` | `Apache-2.0/MIT` | crates.io |
| `portable-atomic` | `1.15.0` | `Apache-2.0 OR MIT` | crates.io |
| `proc-macro2` | `1.0.107` | `MIT OR Apache-2.0` | crates.io |
| `profiling` | `1.0.18` | `MIT OR Apache-2.0` | crates.io |
| `pxfm` | `0.1.30` | `BSD-3-Clause OR Apache-2.0` | crates.io |
| `quick-error` | `2.0.1` | `MIT/Apache-2.0` | crates.io |
| `quinn` | `0.11.12` | `MIT OR Apache-2.0` | crates.io |
| `quinn-proto` | `0.11.19` | `MIT OR Apache-2.0` | crates.io |
| `quinn-udp` | `0.5.16` | `MIT OR Apache-2.0` | crates.io |
| `quote` | `1.0.47` | `MIT OR Apache-2.0` | crates.io |
| `rand` | `0.10.5` | `MIT OR Apache-2.0` | crates.io |
| `rand_core` | `0.10.1` | `MIT OR Apache-2.0` | crates.io |
| `rand_pcg` | `0.10.3` | `MIT OR Apache-2.0` | crates.io |
| `raw-window-handle` | `0.6.2` | `MIT OR Apache-2.0 OR Zlib` | crates.io |
| `regex` | `1.13.2` | `MIT OR Apache-2.0` | crates.io |
| `regex-automata` | `0.4.19` | `MIT OR Apache-2.0` | crates.io |
| `regex-syntax` | `0.8.12` | `MIT OR Apache-2.0` | crates.io |
| `renderdoc-sys` | `1.1.0` | `MIT OR Apache-2.0` | crates.io |
| `resvg` | `0.45.1` | `Apache-2.0 OR MIT` | crates.io |
| `rgb` | `0.8.53` | `MIT` | crates.io |
| `ring` | `0.17.14` | `Apache-2.0 AND ISC` | crates.io |
| `rodio` | `0.20.1` | `MIT OR Apache-2.0` | crates.io |
| `roxmltree` | `0.20.0` | `MIT OR Apache-2.0` | crates.io |
| `rustc-hash` | `1.1.0` | `Apache-2.0/MIT` | crates.io |
| `rustc-hash` | `2.1.4` | `Apache-2.0 OR MIT` | crates.io |
| `rustls` | `0.23.49` | `Apache-2.0 OR ISC OR MIT` | crates.io |
| `rustls-pki-types` | `1.16.0` | `MIT OR Apache-2.0` | crates.io |
| `rustls-platform-verifier` | `0.7.1` | `MIT OR Apache-2.0` | crates.io |
| `rustls-webpki` | `0.103.17` | `ISC` | crates.io |
| `rustversion` | `1.0.23` | `MIT OR Apache-2.0` | crates.io |
| `rustybuzz` | `0.20.1` | `MIT` | crates.io |
| `ryu` | `1.0.23` | `Apache-2.0 OR BSL-1.0` | crates.io |
| `scopeguard` | `1.2.0` | `MIT OR Apache-2.0` | crates.io |
| `security-framework` | `3.7.0` | `MIT OR Apache-2.0` | crates.io |
| `security-framework-sys` | `2.17.0` | `MIT OR Apache-2.0` | crates.io |
| `serde` | `1.0.228` | `MIT OR Apache-2.0` | crates.io |
| `serde_core` | `1.0.228` | `MIT OR Apache-2.0` | crates.io |
| `serde_derive` | `1.0.228` | `MIT OR Apache-2.0` | crates.io |
| `serde_json` | `1.0.145` | `MIT OR Apache-2.0` | crates.io |
| `shlex` | `1.3.0` | `MIT OR Apache-2.0` | crates.io |
| `shlex` | `2.0.1` | `MIT OR Apache-2.0` | crates.io |
| `simd-adler32` | `0.3.10` | `MIT` | crates.io |
| `simdutf8` | `0.1.5` | `MIT OR Apache-2.0` | crates.io |
| `simplecss` | `0.2.2` | `Apache-2.0 OR MIT` | crates.io |
| `siphasher` | `1.0.4` | `MIT OR Apache-2.0` | crates.io |
| `slab` | `0.4.12` | `MIT` | crates.io |
| `slotmap` | `1.1.1` | `Zlib` | crates.io |
| `smallvec` | `1.16.6` | `MIT OR Apache-2.0` | crates.io |
| `smol_str` | `0.2.2` | `MIT OR Apache-2.0` | crates.io |
| `socket2` | `0.6.7` | `MIT OR Apache-2.0` | crates.io |
| `spirv` | `0.3.0+sdk-1.3.268.0` | `Apache-2.0` | crates.io |
| `static_assertions` | `1.1.0` | `MIT OR Apache-2.0` | crates.io |
| `strict-num` | `0.1.1` | `MIT` | crates.io |
| `strum` | `0.26.3` | `MIT` | crates.io |
| `strum_macros` | `0.26.4` | `MIT` | crates.io |
| `subtle` | `2.6.1` | `BSD-3-Clause` | crates.io |
| `svgtypes` | `0.15.3` | `Apache-2.0 OR MIT` | crates.io |
| `symphonia` | `0.5.5` | `MPL-2.0` | crates.io |
| `symphonia-bundle-mp3` | `0.5.5` | `MPL-2.0` | crates.io |
| `symphonia-core` | `0.5.5` | `MPL-2.0` | crates.io |
| `symphonia-metadata` | `0.5.5` | `MPL-2.0` | crates.io |
| `syn` | `2.0.119` | `MIT OR Apache-2.0` | crates.io |
| `syn` | `3.0.10` | `MIT OR Apache-2.0` | crates.io |
| `termcolor` | `1.4.1` | `Unlicense OR MIT` | crates.io |
| `thiserror` | `2.0.21` | `MIT OR Apache-2.0` | crates.io |
| `thiserror-impl` | `2.0.21` | `MIT OR Apache-2.0` | crates.io |
| `tiny-skia` | `0.11.4` | `BSD-3-Clause` | crates.io |
| `tiny-skia-path` | `0.11.4` | `BSD-3-Clause` | crates.io |
| `tinyvec` | `1.13.3` | `Zlib OR Apache-2.0 OR MIT` | crates.io |
| `tokio` | `1.54.1` | `MIT` | crates.io |
| `tokio-macros` | `2.7.2` | `MIT` | crates.io |
| `tracing` | `0.1.44` | `MIT` | crates.io |
| `tracing-core` | `0.1.36` | `MIT` | crates.io |
| `ttf-parser` | `0.25.1` | `MIT OR Apache-2.0` | crates.io |
| `unicode-bidi` | `0.3.18` | `MIT OR Apache-2.0` | crates.io |
| `unicode-bidi-mirroring` | `0.4.0` | `MIT/Apache-2.0` | crates.io |
| `unicode-ccc` | `0.4.0` | `MIT/Apache-2.0` | crates.io |
| `unicode-ident` | `1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` | crates.io |
| `unicode-properties` | `0.1.5` | `(MIT OR Apache-2.0) AND Unicode-3.0` | crates.io |
| `unicode-script` | `0.5.9` | `MIT OR Apache-2.0` | crates.io |
| `unicode-vo` | `0.1.0` | `MIT/Apache-2.0` | crates.io |
| `unicode-width` | `0.1.14` | `MIT OR Apache-2.0` | crates.io |
| `unicode-xid` | `0.2.6` | `MIT OR Apache-2.0` | crates.io |
| `untrusted` | `0.9.0` | `ISC` | crates.io |
| `usvg` | `0.45.1` | `Apache-2.0 OR MIT` | crates.io |
| `version_check` | `0.9.5` | `MIT/Apache-2.0` | crates.io |
| `weezl` | `0.1.12` | `MIT OR Apache-2.0` | crates.io |
| `wgpu` | `24.0.5` | `MIT OR Apache-2.0` | crates.io |
| `wgpu-core` | `24.0.5` | `MIT OR Apache-2.0` | crates.io |
| `wgpu-hal` | `24.0.4` | `MIT OR Apache-2.0` | crates.io |
| `wgpu-types` | `24.0.0` | `MIT OR Apache-2.0` | crates.io |
| `winit` | `0.30.12` | `Apache-2.0` | crates.io |
| `xmlwriter` | `0.1.0` | `MIT` | crates.io |
| `zeroize` | `1.9.2` | `Apache-2.0 OR MIT` | crates.io |
| `zlib-rs` | `0.6.9` | `Zlib` | crates.io |
| `zune-core` | `0.4.12` | `MIT OR Apache-2.0 OR Zlib` | crates.io |
| `zune-jpeg` | `0.4.21` | `MIT OR Apache-2.0 OR Zlib` | crates.io |

## Additional Cached Non-Darwin `Cargo.lock` Crates (70 crates)

License distribution:

| SPDX License Expression | Count |
| --- | ---: |
| `MIT OR Apache-2.0` | 31 |
| `MIT` | 21 |
| `Apache-2.0` | 4 |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 4 |
| `MIT/Apache-2.0` | 3 |
| `Apache-2.0 OR MIT` | 2 |
| `Apache-2.0/MIT` | 1 |
| `Unlicense/MIT` | 1 |
| `Unlicense OR MIT` | 1 |
| `MIT OR Apache-2.0 OR Zlib` | 1 |
| `BSD-2-Clause OR Apache-2.0 OR MIT` | 1 |

| Crate | Version | License |
| --- | --- | --- |
| `ahash` | `0.8.16` | `MIT OR Apache-2.0` |
| `alsa` | `0.9.1` | `Apache-2.0/MIT` |
| `alsa-sys` | `0.3.1` | `MIT` |
| `as-raw-xcb-connection` | `1.0.1` | `MIT OR Apache-2.0` |
| `atomic-waker` | `1.1.2` | `Apache-2.0 OR MIT` |
| `calloop` | `0.13.0` | `MIT` |
| `calloop-wayland-source` | `0.3.0` | `MIT` |
| `core_detect` | `1.0.0` | `MIT/Apache-2.0` |
| `crossbeam-utils` | `0.8.23` | `MIT OR Apache-2.0` |
| `dlib` | `0.5.3` | `MIT` |
| `downcast-rs` | `1.2.1` | `MIT/Apache-2.0` |
| `errno` | `0.3.15` | `MIT OR Apache-2.0` |
| `fontconfig-parser` | `0.5.9` | `MIT` |
| `futures-core` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-task` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-util` | `0.3.34` | `MIT OR Apache-2.0` |
| `gethostname` | `1.1.0` | `Apache-2.0` |
| `gl_generator` | `0.14.0` | `Apache-2.0` |
| `glutin_wgl_sys` | `0.6.1` | `Apache-2.0` |
| `gpu-allocator` | `0.27.0` | `MIT OR Apache-2.0` |
| `khronos_api` | `3.1.0` | `Apache-2.0` |
| `linux-raw-sys` | `0.12.1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `linux-raw-sys` | `0.4.15` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `percent-encoding` | `2.3.2` | `MIT OR Apache-2.0` |
| `polling` | `3.12.0` | `Apache-2.0 OR MIT` |
| `presser` | `0.3.1` | `MIT OR Apache-2.0` |
| `quick-xml` | `0.41.0` | `MIT` |
| `range-alloc` | `0.1.5` | `MIT OR Apache-2.0` |
| `roxmltree` | `0.21.2` | `MIT OR Apache-2.0` |
| `rustix` | `0.38.44` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `rustix` | `1.1.6` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `same-file` | `1.0.6` | `Unlicense/MIT` |
| `scoped-tls` | `1.0.1` | `MIT/Apache-2.0` |
| `sctk-adwaita` | `0.10.1` | `MIT` |
| `smithay-client-toolkit` | `0.19.2` | `MIT` |
| `thiserror` | `1.0.69` | `MIT OR Apache-2.0` |
| `thiserror-impl` | `1.0.69` | `MIT OR Apache-2.0` |
| `unicode-segmentation` | `1.13.3` | `MIT OR Apache-2.0` |
| `wayland-backend` | `0.3.17` | `MIT` |
| `wayland-client` | `0.31.15` | `MIT` |
| `wayland-csd-frame` | `0.3.0` | `MIT` |
| `wayland-cursor` | `0.31.14` | `MIT` |
| `wayland-protocols` | `0.32.13` | `MIT` |
| `wayland-protocols-plasma` | `0.3.12` | `MIT` |
| `wayland-protocols-wlr` | `0.3.12` | `MIT` |
| `wayland-scanner` | `0.31.11` | `MIT` |
| `wayland-sys` | `0.31.11` | `MIT` |
| `winapi-util` | `0.1.11` | `Unlicense OR MIT` |
| `windows` | `0.54.0` | `MIT OR Apache-2.0` |
| `windows` | `0.58.0` | `MIT OR Apache-2.0` |
| `windows-core` | `0.54.0` | `MIT OR Apache-2.0` |
| `windows-core` | `0.58.0` | `MIT OR Apache-2.0` |
| `windows-implement` | `0.58.0` | `MIT OR Apache-2.0` |
| `windows-interface` | `0.58.0` | `MIT OR Apache-2.0` |
| `windows-link` | `0.2.1` | `MIT OR Apache-2.0` |
| `windows-result` | `0.1.2` | `MIT OR Apache-2.0` |
| `windows-result` | `0.2.0` | `MIT OR Apache-2.0` |
| `windows-strings` | `0.1.0` | `MIT OR Apache-2.0` |
| `windows-sys` | `0.52.0` | `MIT OR Apache-2.0` |
| `windows-sys` | `0.61.2` | `MIT OR Apache-2.0` |
| `windows-targets` | `0.52.6` | `MIT OR Apache-2.0` |
| `windows_x86_64_msvc` | `0.52.6` | `MIT OR Apache-2.0` |
| `x11-dl` | `2.21.0` | `MIT` |
| `x11rb` | `0.13.2` | `MIT OR Apache-2.0` |
| `x11rb-protocol` | `0.13.2` | `MIT OR Apache-2.0` |
| `xcursor` | `0.3.12` | `MIT` |
| `xkbcommon-dl` | `0.4.2` | `MIT` |
| `xkeysym` | `0.2.1` | `MIT OR Apache-2.0 OR Zlib` |
| `xml-rs` | `0.8.29` | `MIT` |
| `zerocopy` | `0.8.66` | `BSD-2-Clause OR Apache-2.0 OR MIT` |

## Uncached Non-Darwin `Cargo.lock` Entries (85 crates)

Present in `Cargo.lock` for non-darwin targets (`android`, `windows`, `linux`, `wasm32`, or optional feature paths) and absent from the local offline registry cache:

| Crate | Version |
| --- | --- |
| `android-activity` | `0.6.1` |
| `android-properties` | `0.2.2` |
| `android_system_properties` | `0.1.7` |
| `bumpalo` | `3.20.4` |
| `cesu8` | `1.1.0` |
| `combine` | `4.6.9` |
| `concurrent-queue` | `2.5.0` |
| `cpufeatures` | `0.3.2` |
| `hermit-abi` | `0.5.3` |
| `jni` | `0.21.1` |
| `jni` | `0.22.4` |
| `jni-macros` | `0.22.4` |
| `jni-sys` | `0.3.1` |
| `jni-sys` | `0.4.1` |
| `jni-sys-macros` | `0.4.1` |
| `js-sys` | `0.3.107` |
| `libredox` | `0.1.25` |
| `ndk` | `0.8.0` |
| `ndk` | `0.9.0` |
| `ndk-context` | `0.1.1` |
| `ndk-sys` | `0.5.0+25.2.9519653` |
| `ndk-sys` | `0.6.0+11769913` |
| `num-derive` | `0.4.2` |
| `num_enum` | `0.7.6` |
| `num_enum_derive` | `0.7.6` |
| `objc2-cloud-kit` | `0.2.2` |
| `objc2-contacts` | `0.2.2` |
| `objc2-core-location` | `0.2.2` |
| `objc2-link-presentation` | `0.2.2` |
| `objc2-symbols` | `0.2.2` |
| `objc2-ui-kit` | `0.2.2` |
| `objc2-uniform-type-identifiers` | `0.2.2` |
| `objc2-user-notifications` | `0.2.2` |
| `oboe` | `0.6.1` |
| `oboe-sys` | `0.6.1` |
| `openssl-probe` | `0.2.2` |
| `orbclient` | `0.3.55` |
| `pin-project` | `1.2.0` |
| `pin-project-internal` | `1.2.0` |
| `plain` | `0.2.3` |
| `proc-macro-crate` | `3.5.0` |
| `r-efi` | `7.2.0` |
| `redox_syscall` | `0.4.1` |
| `redox_syscall` | `0.5.18` |
| `redox_syscall` | `0.9.5` |
| `rustc_version` | `0.4.1` |
| `rustls-native-certs` | `0.8.5` |
| `rustls-platform-verifier-android` | `0.2.0` |
| `schannel` | `0.1.31` |
| `semver` | `1.0.28` |
| `simd_cesu8` | `1.2.1` |
| `toml_datetime` | `1.1.3+spec-1.1.0` |
| `toml_edit` | `0.25.21+spec-1.1.0` |
| `toml_parser` | `1.1.7+spec-1.1.0` |
| `walkdir` | `2.5.1` |
| `wasi` | `0.11.1+wasi-snapshot-preview1` |
| `wasm-bindgen` | `0.2.130` |
| `wasm-bindgen-futures` | `0.4.80` |
| `wasm-bindgen-macro` | `0.2.130` |
| `wasm-bindgen-macro-support` | `0.2.130` |
| `wasm-bindgen-shared` | `0.2.130` |
| `web-sys` | `0.3.107` |
| `web-time` | `1.1.0` |
| `webpki-root-certs` | `1.0.12` |
| `windows-link` | `0.101.0` |
| `windows-sys` | `0.101.0` |
| `windows-sys` | `0.45.0` |
| `windows-sys` | `0.59.0` |
| `windows-targets` | `0.42.2` |
| `windows_aarch64_gnullvm` | `0.42.2` |
| `windows_aarch64_gnullvm` | `0.52.6` |
| `windows_aarch64_msvc` | `0.42.2` |
| `windows_aarch64_msvc` | `0.52.6` |
| `windows_i686_gnu` | `0.42.2` |
| `windows_i686_gnu` | `0.52.6` |
| `windows_i686_gnullvm` | `0.52.6` |
| `windows_i686_msvc` | `0.42.2` |
| `windows_i686_msvc` | `0.52.6` |
| `windows_x86_64_gnu` | `0.42.2` |
| `windows_x86_64_gnu` | `0.52.6` |
| `windows_x86_64_gnullvm` | `0.42.2` |
| `windows_x86_64_gnullvm` | `0.52.6` |
| `windows_x86_64_msvc` | `0.42.2` |
| `winnow` | `1.0.5` |
| `zerocopy-derive` | `0.8.66` |

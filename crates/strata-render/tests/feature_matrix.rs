use std::{fs, path::Path};
use strata_render::Pixels;
use syn::{
    punctuated::Punctuated,
    visit::{self, Visit},
    Attribute, Expr, Lit, Meta, Token,
};

fn requires_native(condition: &Meta) -> bool {
    match condition {
        Meta::NameValue(pair) if pair.path.is_ident("feature") => {
            matches!(&pair.value, Expr::Lit(value) if matches!(&value.lit, Lit::Str(s) if s.value() == "native"))
        }
        Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => {
            let terms = list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .unwrap();
            if list.path.is_ident("all") {
                terms.iter().any(requires_native)
            } else {
                !terms.is_empty() && terms.iter().all(requires_native)
            }
        }
        _ => false,
    }
}

#[derive(Default)]
struct NativeGateScan {
    gated: bool,
    ungated: Vec<&'static str>,
}

impl NativeGateScan {
    fn scope(&mut self, attrs: &[Attribute], scan: impl FnOnce(&mut Self)) {
        let enclosing_gate = self.gated;
        self.gated |= attrs.iter().any(|attr| {
            attr.path().is_ident("cfg")
                && attr.parse_args().is_ok_and(|meta| requires_native(&meta))
        });
        scan(self);
        self.gated = enclosing_gate;
    }
}

impl<'ast> Visit<'ast> for NativeGateScan {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.scope(&item.attrs, |scan| visit::visit_item_mod(scan, item));
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        self.scope(&item.attrs, |scan| visit::visit_item_impl(scan, item));
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.scope(&item.attrs, |scan| visit::visit_item_fn(scan, item));
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.scope(&item.attrs, |scan| visit::visit_impl_item_fn(scan, item));
    }

    fn visit_expr_block(&mut self, block: &'ast syn::ExprBlock) {
        self.scope(&block.attrs, |scan| visit::visit_expr_block(scan, block));
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let mut segments = path.segments.iter().rev();
        if let (false, Some(member), Some(owner)) = (self.gated, segments.next(), segments.next()) {
            if owner.ident == "pollster" && member.ident == "block_on" {
                self.ungated.push("pollster::block_on");
            }
            if owner.ident == "Maintain" && member.ident.to_string().starts_with("Wait") {
                self.ungated.push("Maintain::Wait");
            }
        }
        visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, invocation: &'ast syn::Macro) {
        if !self.gated {
            let tokens = invocation
                .tokens
                .to_string()
                .split_whitespace()
                .collect::<String>();
            for name in ["pollster::block_on", "Maintain::Wait"] {
                if tokens.contains(name) {
                    self.ungated.push(name);
                }
            }
        }
    }
}

fn scan_sources(dir: &Path, failures: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan_sources(&path, failures);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let source = fs::read_to_string(&path).unwrap();
            let file =
                syn::parse_file(&source).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
            let mut scan = NativeGateScan::default();
            scan.scope(&file.attrs, |scan| scan.visit_file(&file));
            failures.extend(
                scan.ungated
                    .iter()
                    .map(|name| format!("{}: {name}", path.display())),
            );
        }
    }
}

#[test]
fn blocking_gpu_operations_require_native() {
    let mut failures = Vec::new();
    scan_sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut failures,
    );
    failures.sort();
    assert!(
        failures.is_empty(),
        "blocking GPU operations missing a native feature gate:\n{}",
        failures.join("\n")
    );
}

#[test]
fn raw_pixels_are_tightly_packed() {
    assert_eq!(Pixels::new(2, 1).as_bytes(), &[0; 8]);
    assert_eq!(
        Pixels::from_pixel(1, 2, [7, 8, 9, 10]).as_bytes(),
        &[7, 8, 9, 10, 7, 8, 9, 10]
    );
    let pixels = Pixels::from_fn(2, 2, |x, y| [x as u8, y as u8, 127, 255]);
    let expected = [
        0, 0, 127, 255, 1, 0, 127, 255, 0, 1, 127, 255, 1, 1, 127, 255,
    ];
    assert_eq!(pixels.dimensions(), (2, 2));
    assert_eq!(pixels.as_bytes(), &expected);
    assert_eq!(Pixels::from_rgba_vec(2, 2, expected.to_vec()), Some(pixels));
    assert!(Pixels::from_rgba_vec(2, 2, vec![0; 15]).is_none());
    assert!(Pixels::from_rgba_vec(2, 2, vec![0; 17]).is_none());
    assert!(Pixels::from_rgba_vec(u32::MAX, u32::MAX, vec![]).is_none());
}

#[test]
fn triangle_resize_filters_all_channels() {
    let pixels = Pixels::from_rgba_vec(2, 1, vec![0, 20, 40, 0, 100, 120, 140, 200]).unwrap();
    assert_eq!(pixels.resize_triangle(2, 1), pixels);
    assert_eq!(pixels.resize_triangle(1, 1).as_bytes(), &[50, 70, 90, 100]);
    assert_eq!(
        pixels.resize_triangle(3, 1).as_bytes(),
        &[0, 20, 40, 0, 50, 70, 90, 100, 100, 120, 140, 200]
    );
    assert_eq!(pixels.resize_triangle(0, 3).dimensions(), (0, 3));
    assert_eq!(Pixels::new(3, 0).resize_triangle(1, 2).as_bytes(), &[0; 8]);
}

#[cfg(feature = "image-codecs")]
#[test]
fn image_conversion_and_triangle_resize_match_image_crate() {
    let source = image::RgbaImage::from_fn(7, 5, |x, y| {
        image::Rgba([
            (x * 113 + y * 31) as u8,
            (x * 17 + y * 43) as u8,
            (x * y * 61) as u8,
            (x * 37 + y * 19) as u8,
        ])
    });
    let pixels = Pixels::from(source.clone());
    assert_eq!(pixels.to_rgba_image(), source);
    for width in 1..=12 {
        for height in 1..=12 {
            let expected = image::imageops::resize(
                &source,
                width,
                height,
                image::imageops::FilterType::Triangle,
            );
            assert_eq!(
                pixels.resize_triangle(width, height).as_bytes(),
                expected.as_raw()
            );
        }
    }
}

#[cfg(feature = "native")]
#[test]
fn frame_gpu_benchmark_produces_positive_samples() {
    use strata_render::{FramePacket, WgpuRenderer};

    let renderer = WgpuRenderer::open().unwrap();
    let vertices = [[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.0, 0.5, 0.0]];
    let frame = FramePacket::triangles(&vertices, [0.0, 0.0, 0.0, 1.0]);
    let (samples, source, telemetry) = renderer
        .benchmark_frame_gpu_ms(&frame, 32, 32, 1, 3)
        .unwrap();
    assert_eq!(samples.len(), 3);
    assert!(samples
        .iter()
        .all(|sample| sample.is_finite() && *sample > 0.0));
    assert!(matches!(source, "gpu_pass_timestamps" | "cpu_submit_wait"));
    #[cfg(target_os = "macos")]
    assert_eq!(source, "gpu_pass_timestamps");
    assert_eq!(telemetry.draw_calls, 1);
    println!(
        "{:?} benchmark timer source: {source}",
        renderer.adapter.backend
    );
}

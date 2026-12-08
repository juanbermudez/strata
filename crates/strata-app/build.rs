use std::{env, fs, path::Path};

const FONTS: [&str; 4] = [
    "ChakraPetch-SemiBold.ttf",
    "ChakraPetch-Bold.ttf",
    "IBMPlexMono-Medium.ttf",
    "IBMPlexMono-Bold.ttf",
];

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set");
    let font_dir = Path::new(&manifest_dir).join("assets").join("fonts");
    let out_path = Path::new(&out_dir);

    for name in FONTS {
        let hex_path = font_dir.join(format!("{name}.hex"));
        println!("cargo:rerun-if-changed={}", hex_path.display());
        let text = fs::read_to_string(&hex_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", hex_path.display()));
        let bytes = decode_hex(&text);
        fs::write(out_path.join(name), bytes)
            .unwrap_or_else(|e| panic!("failed to write decoded font {name}: {e}"));
    }
}

fn decode_hex(input: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 2);
    let mut high: Option<u8> = None;
    for byte in input.bytes() {
        let nibble = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            other => panic!("unexpected byte 0x{other:02x} in hex font asset"),
        };
        if let Some(hi) = high.take() {
            out.push((hi << 4) | nibble);
        } else {
            high = Some(nibble);
        }
    }
    assert!(high.is_none(), "odd number of hex digits in font asset");
    out
}

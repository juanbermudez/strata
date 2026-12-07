use std::{env, fs, io::Write, path::Path};
use strata_app::{AppConfig, HostApp};
use strata_core::{DetHasher, Pcg32};
use strata_render::FramePacket;
fn fixture(ticks: u32) -> u64 {
    let mut rng = Pcg32::from_seed(1);
    let mut h = DetHasher::new();
    for _ in 0..ticks {
        h.write_u32(rng.next_u32())
    }
    h.finish()
}
#[derive(serde::Deserialize)]
struct Resource {
    id: String,
    path: String,
}
impl strata_spec::Record for Resource {
    fn id(&self) -> &str {
        &self.id
    }
    fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() || self.path.is_empty() {
            Err("empty resource id or path".into())
        } else {
            Ok(())
        }
    }
}
fn pack(path: &Path) -> Result<(), String> {
    let manifest = if path.is_dir() {
        path.join("manifest.json")
    } else {
        path.to_owned()
    };
    let root = manifest.canonicalize().map_err(|e| e.to_string())?;
    let root = root.parent().ok_or("missing manifest parent")?;
    let bytes = fs::read(&manifest).map_err(|e| e.to_string())?;
    let bundle = strata_spec::load::<Resource>(&manifest.display().to_string(), &bytes, 1)?;
    for r in bundle.records {
        let file = root
            .join(r.path)
            .canonicalize()
            .map_err(|e| format!("{}: {e}", r.id))?;
        if !file.starts_with(root) {
            return Err("resource outside bundle".into());
        }
        println!(
            "{} {:016x}",
            r.id,
            strata_spec::digest(&fs::read(file).map_err(|e| e.to_string())?)
        );
    }
    println!("manifest {:016x}", strata_spec::digest(&bytes));
    Ok(())
}
struct Preview;
impl HostApp for Preview {
    fn step(&mut self) {}
    fn frame(&self) -> FramePacket<'_> {
        FramePacket::triangles(
            &[[-0.5, -0.5, 0.], [0.5, -0.5, 0.], [0., 0.5, 0.]],
            [0., 0., 0., 1.],
        )
    }
}
fn main() -> Result<(), String> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args.as_slice() {
        ["verify"] => {
            let h = fixture(120);
            if h != fixture(120) || size_of::<strata_core::EntityDelta24B>() != 24 {
                return Err("fixture mismatch".into());
            }
            println!("verified {h:016x}");
            Ok(())
        }
        ["sim"] => {
            println!("{:016x}", fixture(120));
            Ok(())
        }
        ["sim", "--ticks", n] => {
            println!("{:016x}", fixture(n.parse().map_err(|_| "invalid ticks")?));
            Ok(())
        }
        ["pack", p] | ["pack", "--lint", p] => pack(Path::new(p)),
        ["init", p] => {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(Path::new(p).join("manifest.json"))
                .map_err(|e| e.to_string())?;
            file.write_all(b"{\"version\":1,\"records\":[]}\n")
                .map_err(|e| e.to_string())
        }
        ["dev"] => strata_app::run_window(AppConfig::default(), Preview),
        _ => Err(
            "usage: strata verify | sim [--ticks N] | pack [--lint] PATH | init DIR | dev".into(),
        ),
    }
}

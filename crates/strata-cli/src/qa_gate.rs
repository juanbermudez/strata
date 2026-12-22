//! Offline Tier-2 verification and atomic shipping lock publication.

use crate::cook::{
    identity::check_id,
    lock::{CACHE, CANDIDATE, SHIPPING},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
};
use strata_spec::{
    assets::{decode_asset_lock_v1, encode_asset_lock_v1, AssetLockV1},
    qa::{decode_qa_receipt_v1, decode_vlm_verdict_v1, QaReceiptV1, QaStatusV1, VlmVerdictV1},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const USAGE: &str = "usage: strata qa-gate --project DIR --receipt FILE --verdict FILE --recipe FILE --reference FILE --sheets-dir DIR [--promote]";

struct Options<'a> {
    project: &'a Path,
    receipt: &'a Path,
    verdict: &'a Path,
    recipe: &'a Path,
    reference: &'a Path,
    sheets: &'a Path,
    promote: bool,
}

impl<'a> Options<'a> {
    fn parse(mut args: &[&'a str]) -> Result<Self> {
        let mut paths = BTreeMap::new();
        let mut promote = false;
        while !args.is_empty() {
            args = match args {
                ["--promote", rest @ ..] if !promote => {
                    promote = true;
                    rest
                }
                [key, value, rest @ ..]
                    if *key != "--promote" && !value.starts_with("--") && !value.is_empty() =>
                {
                    if paths.insert(*key, Path::new(*value)).is_some() {
                        return Err(USAGE.into());
                    }
                    rest
                }
                _ => return Err(USAGE.into()),
            };
        }
        let options = Self {
            project: paths.remove("--project").ok_or(USAGE)?,
            receipt: paths.remove("--receipt").ok_or(USAGE)?,
            verdict: paths.remove("--verdict").ok_or(USAGE)?,
            recipe: paths.remove("--recipe").ok_or(USAGE)?,
            reference: paths.remove("--reference").ok_or(USAGE)?,
            sheets: paths.remove("--sheets-dir").ok_or(USAGE)?,
            promote,
        };
        if !paths.is_empty() {
            return Err(USAGE.into());
        }
        Ok(options)
    }
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()).into())
}

fn verify_file(path: &Path, expected: &str) -> Result<()> {
    let mut hash = Sha256::new();
    File::open(path)
        .and_then(|mut file| io::copy(&mut file, &mut hash))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if format!("{:x}", hash.finalize()) != expected {
        return Err(format!("digest mismatch for {}", path.display()).into());
    }
    Ok(())
}

fn verify_sheets(dir: &Path, sheets: &BTreeMap<String, String>) -> Result<()> {
    let mut files: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if let Some(stem) = Path::new(&name).file_stem().and_then(|s| s.to_str()) {
            files
                .entry(stem.to_ascii_lowercase())
                .or_default()
                .push(name);
        }
    }
    for (sheet, digest) in sheets {
        let stem = sheet.strip_suffix(".png").unwrap_or(sheet);
        if stem.is_empty()
            || !stem
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        {
            return Err(format!("invalid sheet ID {sheet:?}").into());
        }
        let filename = format!("{stem}.png");
        match files.remove(stem).as_deref() {
            Some([name]) if name == filename.as_str() => verify_file(&dir.join(filename), digest)?,
            _ => return Err(format!("missing or ambiguous sheet {filename}").into()),
        }
    }
    Ok(())
}

fn verify_inputs(options: &Options, receipt: &QaReceiptV1, product: &str) -> Result<VlmVerdictV1> {
    check_id(&receipt.asset_id)?;
    let bytes = read(options.verdict)?;
    let verdict = decode_vlm_verdict_v1(&options.verdict.to_string_lossy(), &bytes)?;
    if let Some(vision) = &receipt.tier2_vision {
        if vision.verdict_sha256 != format!("{:x}", Sha256::digest(&bytes)) {
            return Err("receipt verdict digest mismatch".into());
        }
    }
    if receipt.product_sha256 != verdict.product_sha256 {
        return Err("receipt and verdict product digests differ".into());
    }
    if receipt.sheet_digests_sha256 != verdict.sheet_digests_sha256 {
        return Err("receipt and verdict sheet digests differ".into());
    }
    let blob = options.project.join(CACHE).join(format!("{product}.str2"));
    verify_file(&blob, &receipt.product_sha256)?;
    verify_file(options.recipe, &verdict.recipe_sha256)?;
    verify_file(options.reference, &verdict.reference_sha256)?;
    verify_sheets(options.sheets, &receipt.sheet_digests_sha256)?;
    Ok(verdict)
}

fn check_thresholds(verdict: &VlmVerdictV1) -> Result<()> {
    let scores = verdict.scores;
    for (axis, value) in [
        ("proportions", scores.proportions),
        ("deformation", scores.deformation),
        ("materials_groom", scores.materials_groom),
        ("delighting", scores.delighting),
        ("reference_match", scores.reference_match),
    ] {
        if value < 4.0 {
            return Err(format!("ASSET_SEMANTIC: {axis} {value} below 4.0").into());
        }
    }
    if verdict.unresolved_majors != 0 {
        return Err("ASSET_SEMANTIC: unresolved_majors must be zero".into());
    }
    if verdict.repair_iteration > 2 {
        return Err("ASSET_SEMANTIC: repair_iteration exceeds 2".into());
    }
    Ok(())
}

/// Share cook's stable cache inode across candidate and shipping renames.
#[cfg(unix)]
fn writer_guard(cache: &Path) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    let directory = File::open(cache)?;
    if unsafe { flock(directory.as_raw_fd(), LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(directory)
}

#[cfg(windows)]
fn writer_guard(cache: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(cache.join(".publisher"))
}

fn publish(project: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let path = project.join(format!(".qa-gate-{}.tmp", std::process::id()));
    let mut file = options.open(&path)?;
    let staged = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = staged.and_then(|()| fs::rename(&path, project.join(SHIPPING))) {
        drop(fs::remove_file(path));
        return Err(error);
    }
    #[cfg(unix)]
    File::open(project)?.sync_all()?;
    Ok(())
}

fn read_lock(path: &Path) -> Result<AssetLockV1> {
    Ok(decode_asset_lock_v1(&path.to_string_lossy(), &read(path)?)?)
}

fn promote(project: &Path, asset_id: &str, product: &str, receipt_sha256: &str) -> Result<u64> {
    let mut candidate =
        read_lock(&project.join(CANDIDATE)).map_err(|e| format!("ASSET_DIGEST: {e}"))?;
    let shipping = project.join(SHIPPING);
    if shipping.try_exists()? {
        let shipping = read_lock(&shipping)?;
        if shipping.generation > candidate.generation {
            return Err("ASSET_LOCK_RACE: stale candidate generation".into());
        }
        let mut receipts = BTreeMap::new();
        for entry in &shipping.assets {
            if let Some(receipt) = &entry.qa_receipt_sha256 {
                receipts.insert((&entry.asset_id, &entry.product), receipt);
            }
        }
        for entry in &mut candidate.assets {
            if let Some(&receipt) = receipts.get(&(&entry.asset_id, &entry.product)) {
                entry.qa_receipt_sha256 = Some(receipt.clone());
            }
        }
    }
    let mut matches = candidate
        .assets
        .iter_mut()
        .filter(|entry| entry.asset_id == asset_id);
    let entry = matches
        .next()
        .ok_or("ASSET_DIGEST: asset absent from candidate")?;
    if entry.product != product || matches.next().is_some() {
        return Err(format!("ASSET_DIGEST: expected a unique candidate for {product}").into());
    }
    entry.qa_receipt_sha256 = Some(receipt_sha256.into());
    publish(project, &encode_asset_lock_v1(&candidate)?)?;
    Ok(candidate.generation)
}

fn execute(options: Options) -> Result<()> {
    let bytes = read(options.receipt)?;
    let receipt = decode_qa_receipt_v1(&options.receipt.to_string_lossy(), &bytes)
        .map_err(|e| format!("ASSET_DIGEST: {e}"))?;
    if receipt.tier1_numeric.status != QaStatusV1::Pass {
        return Err(format!("ASSET_SEMANTIC: Tier-1 {:?}", receipt.tier1_numeric.status).into());
    }
    let receipt_sha256 = format!("{:x}", Sha256::digest(&bytes));
    let product = format!("{}@{}", receipt.asset_id, receipt.product_sha256);
    let _guard = options
        .promote
        .then(|| writer_guard(&options.project.join(CACHE)))
        .transpose()
        .map_err(|e| format!("ASSET_LOCK_RACE: {e}"))?;
    let verdict =
        verify_inputs(&options, &receipt, &product).map_err(|e| format!("ASSET_DIGEST: {e}"))?;
    check_thresholds(&verdict)?;
    let mut summary = json!({
        "status": "pass",
        "asset_id": receipt.asset_id,
        "product": product,
        "receipt_sha256": receipt_sha256,
        "promoted": options.promote,
    });
    if options.promote {
        let generation = promote(
            options.project,
            &receipt.asset_id,
            &product,
            &receipt_sha256,
        )?;
        summary["generation"] = generation.into();
        summary["qa_receipt_sha256"] = receipt_sha256.into();
    }
    println!("{summary}");
    Ok(())
}

/// CLI entry point for `strata qa-gate`.
pub fn run(args: &[&str]) -> std::result::Result<(), String> {
    Options::parse(args)
        .and_then(execute)
        .map_err(|e| e.to_string())
}

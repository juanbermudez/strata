//! Deterministic offline asset cooker (`WP-O5.2`–`WP-O5.3`, `[SPEC-ORG-45]`).

pub mod bake_surface;
pub mod bc5;
pub mod budget;
pub mod coverage;
pub mod emit;
pub mod identity;
pub mod ktx2;
pub mod license;
pub mod lock;
pub mod pose_suite;
pub mod textures;

use emit::Product;
use identity::{build_key, check_id, BuildInputs};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path};
use strata_asset::{read_str2, ReadProfile, Str2Writer, STR2_KIND_DEFORMABLE_MESH};
use strata_spec::assets::{
    decode_asset_manifest_v2, decode_asset_sidecar_v1, decode_provenance_v1, LicenseClass,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Options<'a> {
    root: &'a Path,
    profile: &'a str,
    target: &'a str,
    rights_policy: Option<&'a str>,
}

impl Options<'_> {
    fn check_classes(&self, id: &str, classes: &[LicenseClass]) -> Result<()> {
        for warning in license::check_license_classes(self.profile, classes)? {
            eprintln!("warning: {id}: {warning}");
        }
        if classes.contains(&LicenseClass::CommercialApi) {
            let policy = self
                .rights_policy
                .ok_or("ASSET_LICENSE_CLASS: commercial-api requires --rights-policy FILE")?;
            if fs::read(self.root.join(policy))?.is_empty() {
                return Err("ASSET_LICENSE_CLASS: empty rights policy".into());
            }
        }
        Ok(())
    }

    /// The v2 manifest lists IDs. Frozen inputs use the same basename as
    /// provenance, optional asset sidecar and optional array of stress poses.
    fn prepare(&self, id: &str) -> Result<Product> {
        check_id(id)?;
        let mut inputs = BuildInputs {
            profile: self.profile.into(),
            cooker_semver: env!("CARGO_PKG_VERSION").into(),
            encoder_flags: vec!["str2-v1".into(), "surface-64".into()],
            target: self.target.into(),
            ..Default::default()
        };
        let mut source = |suffix: &str| -> Result<Vec<u8>> {
            let name = format!("{id}.{suffix}");
            let bytes = fs::read(self.root.join(&name)).map_err(|e| format!("{name}: {e}"))?;
            inputs.sources.push((name, Sha256::digest(&bytes).into()));
            Ok(bytes)
        };
        let provenance = decode_provenance_v1(
            &format!("{id}.provenance.json"),
            &source("provenance.json")?,
        )?;
        if provenance.asset_id != id {
            return Err(format!("provenance asset_id mismatch for {id}").into());
        }
        self.check_classes(id, &provenance.license_classes)?;
        let sidecar = format!("{id}.asset.json");
        if self.root.join(&sidecar).try_exists()?
            && decode_asset_sidecar_v1(&sidecar, &source("asset.json")?)?.asset_id != id
        {
            return Err(format!("sidecar asset_id mismatch for {id}").into());
        }
        let mut mesh = read_str2(&source("str2")?, ReadProfile::Web)?;
        for lod in &mesh.lods {
            let v = lod.vertex_start as usize;
            let i = lod.index_start as usize;
            bake_surface::bake_surface(
                &mut mesh.vertices[v..v + lod.vertex_count as usize],
                &mesh.indices[i..i + lod.index_count as usize],
            )?;
        }
        if mesh.kind == STR2_KIND_DEFORMABLE_MESH {
            let poses = if self.root.join(format!("{id}.poses.json")).try_exists()? {
                serde_json::from_slice::<Vec<pose_suite::Pose>>(&source("poses.json")?)?
            } else {
                Vec::new()
            };
            let mut held = false;
            for issue in pose_suite::evaluate(&mesh, &poses)? {
                eprintln!(
                    "{:?}: {}: {id} pose {} LOD {} vertices {:?}",
                    issue.severity,
                    issue.code.code_str(),
                    issue.pose,
                    issue.lod,
                    issue.vertices
                );
                held |= issue.severity == pose_suite::Severity::Hold;
            }
            if held {
                return Err(format!("RIG_REST_FALLBACK: {id} held").into());
            }
        }
        Ok(Product {
            asset_id: id.into(),
            bytes: Str2Writer::encode_mesh(&mesh)?,
            build_key_sha256: build_key(&inputs),
            target: self.target.into(),
            license_classes: provenance.license_classes,
        })
    }
}

fn execute(mut args: &[&str]) -> Result<()> {
    let mut options = Options {
        root: Path::new("."),
        profile: "dev",
        target: "all",
        rights_policy: None,
    };
    let mut verify = None;
    while !args.is_empty() {
        args = match args {
            ["--project", dir, rest @ ..] => { options.root = Path::new(dir); rest }
            ["--target", value, rest @ ..] => { options.target = value; rest }
            ["--profile", profile @ ("ship" | "dev"), rest @ ..] => { options.profile = profile; rest }
            ["--rights-policy", path, rest @ ..] => { options.rights_policy = Some(path); rest }
            ["--verify-lock", path, rest @ ..] if !path.starts_with('-') => { verify = Some(Some(*path)); rest }
            ["--verify-lock", rest @ ..] => { verify = Some(None); rest }
            _ => return Err("usage: strata cook [--project DIR] [--target TARGET] [--profile dev|ship] [--rights-policy FILE] [--verify-lock [PATH]]".into()),
        };
    }
    let root = options.root;
    if let Some(path) = verify {
        let name = match path {
            Some(name) => name,
            None if root.join(lock::SHIPPING).try_exists()? => lock::SHIPPING,
            None => lock::CANDIDATE,
        };
        let verified = lock::verify_lock(root, Path::new(name))?;
        for entry in &verified.assets {
            options.check_classes(&entry.asset_id, &entry.license_classes)?;
        }
        return Ok(());
    }
    let expected = lock::generation(root)?;
    let name = "strata.assets.json";
    let manifest = decode_asset_manifest_v2(name, &fs::read(root.join(name))?)?;
    let mut ids = BTreeSet::new();
    let mut products = Vec::new();
    for id in &manifest.assets {
        if !ids.insert(id) {
            return Err(format!("duplicate asset {id}").into());
        }
        products.push(options.prepare(id)?);
    }
    emit::install(root, expected, products, None)?;
    Ok(())
}

pub fn run(args: &[&str]) -> std::result::Result<(), String> {
    execute(args).map_err(|e| e.to_string())
}

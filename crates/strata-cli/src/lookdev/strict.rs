use super::{
    fixture,
    masks::{explain_region, Mask, SIDE},
    render, stress,
};
use crate::{
    cook::{
        identity::{self, BuildInputs},
        lock,
        pose_suite::Pose,
    },
    stage::Stage,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path};
use strata_asset::{read_str2, ReadProfile, Str2Mesh, STR2_KIND_DEFORMABLE_MESH};
use strata_spec::{assets::LicenseClass, qa::*};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct Options<'a> {
    pub out: &'a Path,
    asset: &'a str,
    project: Option<&'a Path>,
    pub reference: Option<&'a Path>,
    pub flags: BTreeSet<&'a str>,
}
impl<'a> Options<'a> {
    fn parse(mut args: &'a [&'a str]) -> Result<Self> {
        let (mut asset, mut out, mut project, mut reference) = (None, None, None, None);
        let mut flags = BTreeSet::new();
        while !args.is_empty() {
            args=match args{
                ["--asset",id,rest @ ..] if asset.is_none()=>{asset=Some(*id);rest}
                ["--out",path,rest @ ..] if out.is_none()=>{out=Some(Path::new(path));rest}
                ["--project",path,rest @ ..] if project.is_none()=>{project=Some(Path::new(path));rest}
                ["--ref",path,rest @ ..] if reference.is_none()=>{reference=Some(Path::new(path));rest}
                [flag @ ("--gate-strict"|"--simulate-no-adapter"|"--simulate-no-timestamps"|"--simulate-missing-ref"|"--simulate-delight-corr"|"--simulate-region-fail"),rest @ ..] if flags.insert(*flag)=>rest,
                _=>return Err("usage: strata lookdev --gate-strict --asset ID --out DIR [--project DIR] [--ref DIR]".into())
            }
        }
        let asset = asset.ok_or("missing --asset")?;
        identity::check_id(asset)?;
        Ok(Self {
            asset,
            out: out.ok_or("missing --out")?,
            project,
            reference,
            flags,
        })
    }
}

pub struct Candidate {
    pub mesh: Str2Mesh,
    pub texture: Vec<u8>,
    pub synthetic: bool,
    pub poses: Vec<Pose>,
    product: String,
    key: String,
    classes: Vec<LicenseClass>,
    bytes: u64,
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
impl Candidate {
    fn load(o: &Options) -> Result<Self> {
        let id = o.asset;
        let mut path = None;
        let mut key = None;
        let mut classes = vec![LicenseClass::Unknown];
        let mut texture = Vec::new();
        let mut poses = Vec::new();
        if let Some(root) = o.project {
            let cache = root.join(lock::CACHE);
            let direct = root.join(format!("{id}.str2"));
            let candidate = root.join(lock::CANDIDATE);
            if candidate.try_exists()? {
                let manifest = lock::verify_lock(root, Path::new(lock::CANDIDATE))?;
                if let Some(entry) = manifest.assets.into_iter().find(|e| e.asset_id == id) {
                    path = Some(cache.join(format!("{}.str2", entry.product)));
                    key = Some(entry.build_key_sha256);
                    classes = entry.license_classes;
                }
            }
            if path.is_none() && direct.try_exists()? {
                path = Some(direct)
            }
            if path.is_none() && cache.is_dir() {
                for item in fs::read_dir(&cache)? {
                    let file = item?.path();
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    if name.starts_with(&format!("{id}@"))
                        && name.ends_with(".str2")
                        && path.replace(file).is_some()
                    {
                        return Err("ambiguous cooked products without candidate lock".into());
                    }
                }
            }
            if path.is_some() {
                for suffix in ["albedo.raw256.ktx2", "raw256.ktx2", "albedo.ktx2", "ktx2"] {
                    let p = root.join(format!("{id}.{suffix}"));
                    if p.try_exists()? {
                        texture = fs::read(p)?;
                        break;
                    }
                }
                let p = root.join(format!("{id}.poses.json"));
                if p.try_exists()? {
                    poses = serde_json::from_slice(&fs::read(p)?)?
                }
            }
        }
        let synthetic = path.is_none();
        let bytes = if let Some(path) = path {
            fs::read(path)?
        } else {
            let (bytes, ktx) = fixture::cook()?;
            texture = ktx;
            classes = vec![LicenseClass::Permissive];
            bytes
        };
        let mesh = read_str2(&bytes, ReadProfile::Native)?;
        if synthetic {
            poses = stress::suite(&mesh)
        }
        let key = key.unwrap_or_else(|| {
            identity::build_key(&BuildInputs {
                profile: "lookdev".into(),
                target: "metal".into(),
                cooker_semver: env!("CARGO_PKG_VERSION").into(),
                sources: vec![
                    (format!("{id}.str2"), Sha256::digest(&bytes).into()),
                    (format!("{id}.ktx2"), Sha256::digest(&texture).into()),
                ],
                ..Default::default()
            })
        });
        Ok(Self {
            mesh,
            synthetic,
            poses,
            product: hash(&bytes),
            key,
            classes,
            bytes: (bytes.len() + texture.len()) as u64,
            texture,
        })
    }
}

pub struct Report {
    pub receipt: QaReceiptV1,
    pub details: Value,
    regions: Vec<Value>,
    pub masks: Value,
}
impl Report {
    fn new(o: &Options, c: &Candidate) -> Self {
        let load = std::process::Command::new("uptime")
            .output()
            .ok()
            .and_then(|out| {
                let line = String::from_utf8_lossy(&out.stdout);
                line.rsplit_once("load average").map(|(_, s)| {
                    s.split_whitespace()
                        .filter_map(|t| t.trim_end_matches(',').parse::<f64>().ok())
                        .collect::<Vec<_>>()
                })
            });
        let numeric = QaNumericV1 {
            status: QaStatusV1::Pass,
            route_cold_bytes: c.bytes,
            route_cold_ceiling: 2_860_000,
            gpu_vs_cpu_max_err_mm_per_m: 0.,
            protected_landmark_err_mm_per_m: 0.,
            pose_unapproved_intersections: 0,
            eyelid_seal_complete: false,
            silhouette_iou_turnaround_min: 0.,
            silhouette_iou_golden_min: 0.,
            baked_shadow_abs_r_ao: 0.,
            baked_shadow_abs_r_up: 0.,
            canopy_green_excess_delta: 0.,
            dark_mask_luma_p05: 0.,
            motion_compensated_shimmer: 0.,
        };
        Self {
            receipt: QaReceiptV1 {
                schema: "strata.qa_receipt.v1".into(),
                asset_id: o.asset.into(),
                build_key_sha256: c.key.clone(),
                product_sha256: c.product.clone(),
                license_classes: c.classes.clone(),
                backend: "unavailable".into(),
                tier1_numeric: numeric,
                sheet_digests_sha256: Default::default(),
                tier2_vision: None,
            },
            details: json!({"synthetic":c.synthetic,"timer_source":"Missing","host_load_avg":load,"texture_sha256":hash(&c.texture),"scale":1.0,"exposure":1.0}),
            masks: json!({"tile_size":SIDE,"format":["start","length","object","material","lod","pass"],"tiles":{}}),
            regions: Vec::new(),
        }
    }
    pub fn flag(
        &mut self,
        status: QaStatusV1,
        check: &str,
        tile: &str,
        mask: Option<&Mask>,
        bounds: [u32; 4],
    ) {
        let current = &mut self.receipt.tier1_numeric.status;
        if *current != QaStatusV1::Fail {
            *current = status
        }
        let mut region = explain_region(
            check,
            mask.map_or(&[], |m| m.draws.as_slice()),
            SIDE,
            bounds,
        );
        region["tile"] = json!(tile);
        region["status"] = json!(status);
        self.regions.push(region);
    }
    fn hold(&mut self, check: &str) {
        self.flag(QaStatusV1::Hold, check, "unavailable", None, [0; 4]);
    }
    fn write(&self, out: &Path) -> Result<QaStatusV1> {
        let path = out.join("explain_region.json");
        let count = self.regions.len();
        if count > 0 {
            fs::write(
                &path,
                serde_json::to_vec_pretty(&json!({"regions":self.regions}))?,
            )?;
        } else if path.try_exists()? {
            fs::remove_file(&path)?
        }
        fs::write(
            out.join("lookdev_details.json"),
            serde_json::to_vec_pretty(&self.details)?,
        )?;
        fs::write(
            out.join("masks_meta.json"),
            serde_json::to_vec(&self.masks)?,
        )?;
        let bytes = encode_qa_receipt_v1(&self.receipt)?;
        let status = decode_qa_receipt_v1("qa_receipt.json", &bytes)?
            .tier1_numeric
            .status;
        fs::write(out.join("qa_receipt.json"), bytes)?;
        eprintln!(
            "{}",
            json!({"status":status,"explain_region":{"path":(count>0).then_some(path),"count":count},"checks":self.regions.iter().map(|v|&v["check"]).collect::<Vec<_>>() })
        );
        Ok(status)
    }
}

fn run(o: Options) -> Result<QaStatusV1> {
    fs::create_dir_all(o.out)?;
    let mut c = Candidate::load(&o)?;
    let mut report = Report::new(&o, &c);
    if o.flags.contains("--simulate-no-adapter") {
        report.hold("missing_adapter")
    } else if o.flags.contains("--simulate-no-timestamps") {
        report.hold("missing_gpu_timestamps")
    } else if o.flags.contains("--simulate-missing-ref")
        || o.reference.is_some_and(|p| !p.is_dir())
        || (!c.synthetic && o.reference.is_none())
    {
        report.hold("missing_reference")
    } else if c.mesh.kind != STR2_KIND_DEFORMABLE_MESH
        || c.mesh.lods.is_empty()
        || c.mesh
            .lods
            .iter()
            .any(|l| l.vertex_count == 0 || l.index_count == 0)
        || c.texture.is_empty()
    {
        report.hold("missing_deformable_or_texture")
    } else if let Ok(mut stage) = Stage::open() {
        let adapter = &stage.gpu.adapter;
        report.receipt.backend = format!("{:?}", adapter.backend).to_ascii_lowercase();
        report.details["adapter"] = json!(adapter.name);
        if report.receipt.backend != "metal" {
            report.hold("missing_metal_adapter")
        } else if let Err(err) = render::gate(&mut stage, &o, &mut c, &mut report) {
            if err.is::<std::io::Error>() {
                return Err(err);
            }
            report.details["unavailable"] = json!(err.to_string());
            report.hold(&err.to_string());
        }
    } else {
        report.hold("missing_adapter")
    }
    report.write(o.out)
}

pub fn strict(args: &[&str]) -> std::result::Result<QaStatusV1, String> {
    Options::parse(args)
        .and_then(run)
        .map_err(|e| e.to_string())
}

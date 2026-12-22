//! Project-local asset tools and synchronous, session-scoped job receipts.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use strata_asset::{read_str2, ReadProfile, Str2DirEntry32B, Str2Header32B};
use strata_observe::{all_codes, DiagCode};

use super::{
    base::{opt, req},
    session::{fail, inside, valid_name, Project},
    Session, ToolError, ToolResult,
};
use crate::cook::{identity, lock};

const MANIFEST: &str = "strata.assets.json";

fn invalid(hint: &str) -> ToolError {
    fail("invalid_arguments", None, hint)
}

fn diagnostic(message: &str) -> Option<DiagCode> {
    let name = message.split(':').next()?;
    all_codes()
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(name))
        .map(|d| d.code)
}

fn as_text(path: &Path) -> Result<&str, ToolError> {
    path.to_str()
        .ok_or_else(|| invalid("Use UTF-8 project paths."))
}

fn local(root: &Path, rel: &str) -> Result<PathBuf, ToolError> {
    if rel.is_empty() || rel.contains('\0') {
        return Err(invalid("Provide a nonempty project path."));
    }
    inside(root, rel)
}

pub fn inspect(s: &mut Session, a: &Value) -> ToolResult {
    let rel = opt::<String>(a, "path")?.unwrap_or_else(|| MANIFEST.into());
    let path = local(s.root(), &rel)?;
    let name = path.file_name().and_then(|v| v.to_str()).unwrap_or("");
    let bytes = fs::read(&path).map_err(|e| fail("io_error", None, &e.to_string()))?;
    if matches!(name, MANIFEST | lock::CANDIDATE | lock::SHIPPING) || name.ends_with(".lock.json") {
        let document: Value = serde_json::from_slice(&bytes)
            .map_err(|e| fail("decode_failed", None, &e.to_string()))?;
        return Ok(json!({"path":rel, "bytes":bytes.len(), "document":document}));
    }
    let mesh = read_str2(&bytes, ReadProfile::Native).map_err(|e| {
        fail(
            "invalid_asset",
            diagnostic(e.code().code_str()),
            &e.to_string(),
        )
    })?;
    let header: Str2Header32B = bytemuck::pod_read_unaligned(&bytes[..32]);
    let offset = u64::from_le(header.dir_offset) as usize;
    let sections: Vec<_> = bytes[offset..]
        .chunks_exact(32)
        .take(u32::from_le(header.section_count) as usize)
        .map(|bytes| {
            let e: Str2DirEntry32B = bytemuck::pod_read_unaligned(bytes);
            json!({"semantic":String::from_utf8_lossy(&e.semantic.to_ne_bytes()),
                "codec":u16::from_le(e.codec), "stride":u16::from_le(e.stride),
                "count":u32::from_le(e.count), "decoded_len":u32::from_le(e.decoded_len),
                "offset":u64::from_le(e.offset), "stored_len":u64::from_le(e.stored_len)})
        })
        .collect();
    Ok(
        json!({"path":rel, "header":{"magic":"STR2","version":u16::from_le(header.version),
        "kind":mesh.kind, "flags":u32::from_le(header.flags),"file_len":bytes.len(),
        "section_count":sections.len(), "dir_offset":offset}, "sections":sections,
        "rig":{"joints":mesh.joints.len(), "sockets":mesh.sockets.len(),
            "twist_links":mesh.twist_links.len(), "corrective_drivers":mesh.corrective_drivers.len(),
            "contract":mesh.rig_contract_ref.map(|r| json!({"family_sha256":r.family_sha256,
                "joint_names_sha256":r.joint_names_sha256}))}}),
    )
}

pub(super) enum JobRecord {
    Done(Value),
    Failed { code: String, detail: String },
}

impl JobRecord {
    fn response(&self, id: &str) -> Value {
        match self {
            Self::Done(receipt) => json!({"job_id":id,"status":"done","receipt":receipt}),
            Self::Failed { code, detail } => {
                json!({"job_id":id,"status":"failed","code":code,"detail":detail})
            }
        }
    }
}

pub fn job_status(s: &mut Session, a: &Value) -> ToolResult {
    let id: String = req(a, "job_id")?;
    s.jobs
        .get(&id)
        .map(|job| job.response(&id))
        .ok_or_else(|| fail("unknown_job", None, "Use a job_id from this session."))
}

struct Job {
    tool: &'static str,
    argv: Vec<String>,
    inputs: identity::BuildInputs,
}

impl Job {
    fn new(tool: &'static str) -> Self {
        Self {
            tool,
            argv: Vec::new(),
            inputs: identity::BuildInputs {
                cooker_semver: env!("CARGO_PKG_VERSION").into(),
                ..Default::default()
            },
        }
    }

    fn source(&mut self, root: &Path, rel: &str) -> Result<PathBuf, ToolError> {
        let path = local(root, rel)?;
        if path.is_file() {
            let digest = (|| {
                let mut hash = Sha256::new();
                std::io::copy(&mut fs::File::open(&path)?, &mut hash)?;
                Ok::<[u8; 32], std::io::Error>(hash.finalize().into())
            })()
            .map_err(|e| fail("io_error", None, &e.to_string()))?;
            self.inputs.sources.push((rel.to_owned(), digest));
        }
        Ok(path)
    }

    fn path(&mut self, root: &Path, flag: &str, rel: &str) -> Result<(), ToolError> {
        let path = self.source(root, rel)?;
        if !flag.is_empty() {
            self.argv.push(flag.into());
        }
        self.argv.push(as_text(&path)?.into());
        Ok(())
    }

    fn run(
        self,
        s: &mut Session,
        a: &Value,
        execute: impl FnOnce(&[&str]) -> Result<Value, String>,
    ) -> ToolResult {
        let build_key =
            opt::<String>(a, "build_key")?.unwrap_or_else(|| identity::build_key(&self.inputs));
        let mut canonical = a.clone();
        canonical.sort_all_objects();
        let mut hash = Sha256::new();
        hash.update(self.tool);
        hash.update([0]);
        hash.update(canonical.to_string());
        hash.update([0]);
        hash.update(&build_key);
        let id = format!("{:x}", hash.finalize());
        let record = s.jobs.entry(id.clone()).or_insert_with(|| {
            let argv: Vec<_> = self.argv.iter().map(String::as_str).collect();
            match execute(&argv) {
                Ok(mut receipt) => {
                    receipt["tool"] = json!(self.tool);
                    receipt["build_key"] = json!(build_key);
                    JobRecord::Done(receipt)
                }
                Err(detail) => {
                    let code = diagnostic(&detail)
                        .map(|d| d.id())
                        .unwrap_or_else(|| format!("{}_failed", self.tool));
                    JobRecord::Failed {
                        code,
                        detail: detail.chars().take(2048).collect(),
                    }
                }
            }
        });
        Ok(record.response(&id))
    }
}

/// The import and lookdev entry points write to stdout, which is reserved
/// for JSON-RPC in the parent. Dispatch through the same binary without a shell.
fn captured(command: &str, argv: &[&str]) -> Result<Value, String> {
    let output = Command::new(env::current_exe().map_err(|e| e.to_string())?)
        .arg(command)
        .args(argv)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        let message = message
            .trim()
            .strip_prefix("Error: ")
            .unwrap_or(message.trim());
        return Err(serde_json::from_str(message).unwrap_or_else(|_| message.into()));
    }
    Ok(
        json!({"bytes":output.stdout.len(), "sha256":format!("{:x}", Sha256::digest(output.stdout))}),
    )
}

pub fn import(s: &mut Session, a: &Value) -> ToolResult {
    let mut job = Job::new("asset_import");
    job.path(s.root(), "", &req::<String>(a, "path")?)?;
    job.run(s, a, |argv| captured("import", argv))
}

pub fn cook(s: &mut Session, a: &Value) -> ToolResult {
    let root = s.root();
    let mut job = Job::new("asset_cook");
    let target = opt::<String>(a, "target")?.unwrap_or_else(|| "all".into());
    let profile = opt::<String>(a, "profile")?.unwrap_or_else(|| "dev".into());
    if !matches!(profile.as_str(), "dev" | "ship") {
        return Err(invalid("Use the dev or ship profile."));
    }
    job.inputs.target = target.clone();
    job.inputs.profile = profile.clone();
    job.argv = vec![
        "--project".into(),
        as_text(root)?.into(),
        "--target".into(),
        target,
        "--profile".into(),
        profile,
    ];
    for rel in [lock::CACHE, lock::CANDIDATE, lock::SHIPPING] {
        inside(root, rel)?;
    }
    if let Some(rel) = opt::<String>(a, "rights_policy")? {
        job.source(root, &rel)?;
        job.argv.extend(["--rights-policy".into(), rel]);
    }
    let verify = match &a["verify_lock"] {
        Value::String(path) => Some(path.as_str()),
        Value::Bool(true) => Some(if root.join(lock::SHIPPING).is_file() {
            lock::SHIPPING
        } else {
            lock::CANDIDATE
        }),
        Value::Null | Value::Bool(false) => None,
        _ => return Err(invalid("verify_lock must be a boolean or a lock path.")),
    };
    if let Some(rel) = verify {
        job.source(root, rel)?;
        job.argv.extend(["--verify-lock".into(), rel.to_owned()]);
    } else {
        let manifest = job.source(root, MANIFEST)?;
        if let Ok(bytes) = fs::read(manifest) {
            if let Ok(doc) = strata_spec::assets::decode_asset_manifest_v2(MANIFEST, &bytes) {
                for id in doc.assets {
                    identity::check_id(&id).map_err(|e| invalid(&e.to_string()))?;
                    for suffix in ["provenance.json", "asset.json", "str2", "poses.json"] {
                        job.source(root, &format!("{id}.{suffix}"))?;
                    }
                }
            }
        }
    }
    job.run(s, a, |argv| {
        crate::cook::run(argv)?;
        Ok(json!({"verified":verify, "candidate":verify.is_none().then_some(lock::CANDIDATE)}))
    })
}

pub fn lookdev(s: &mut Session, a: &Value) -> ToolResult {
    let mut job = Job::new("asset_lookdev");
    let out: String = req(a, "out")?;
    let path = local(s.root(), &out)?;
    if path
        .extension()
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("png"))
    {
        return Err(invalid("Use a .png output file."));
    }
    job.argv.extend(["--out".into(), as_text(&path)?.into()]);
    for key in ["glb", "hdr", "ref"] {
        if let Some(rel) = opt::<String>(a, key)? {
            job.path(s.root(), &format!("--{key}"), &rel)?;
        }
    }
    if let Some(mode) = opt::<String>(a, "tonemap")? {
        job.argv.extend(["--tonemap".into(), mode]);
    }
    for key in ["interior", "debug_albedo", "gate_strict"] {
        if opt::<bool>(a, key)?.unwrap_or_default() {
            job.argv.push(format!("--{}", key.replace('_', "-")));
        }
    }
    job.run(s, a, |argv| {
        captured("lookdev", argv)?;
        Ok(json!({"out":out}))
    })
}

pub fn qa_gate(s: &mut Session, a: &Value) -> ToolResult {
    let mut job = Job::new("asset_qa_gate");
    job.path(s.root(), "--verdict", &req::<String>(a, "verdict")?)?;
    job.run(s, a, |argv| crate::qa_gate::run(argv).map(|_| json!({})))
}

fn allowed(s: &Session) -> bool {
    s.allow_dcc
        || Project::open(s.root())
            .ok()
            .and_then(|p| p.manifest.mcp)
            .is_some_and(|c| c.allow_dcc)
}

fn executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    true
}

pub fn discover(s: &mut Session, a: &Value) -> ToolResult {
    let configured = opt::<String>(a, "path")?
        .map(|rel| local(s.root(), &rel))
        .transpose()?
        .or_else(|| env::var_os("BLENDER_PATH").map(PathBuf::from));
    let on_path = env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|dir| dir.join(format!("blender{}", env::consts::EXE_SUFFIX)))
            .find(|p| executable(p))
    });
    let path = configured.as_ref().or(on_path.as_ref());
    Ok(
        json!({"blender":path, "on_path":on_path.is_some(), "exists":path.is_some_and(|p| p.is_file()),
        "executable":path.is_some_and(|p| executable(p)), "allow_dcc":allowed(s),
        "version":Value::Null, "license_class":"copyleft-tool"}),
    )
}

pub fn run_recipe(s: &mut Session, a: &Value) -> ToolResult {
    if !allowed(s) {
        return Err(fail(
            "dcc_not_allowed",
            Some(DiagCode::DCC_NOT_ALLOWED),
            "Enable --allow-dcc or set mcp.allow_dcc in the project manifest.",
        ));
    }
    let recipe: String = req(a, "recipe")?;
    if !valid_name(&recipe)
        || recipe.starts_with('-')
        || a.as_object().is_none_or(|args| {
            args.keys()
                .any(|k| !matches!(k.as_str(), "recipe" | "args" | "build_key"))
        })
    {
        return Err(invalid(
            "Use a recipe identifier and a project JSON args path.",
        ));
    }
    let mut job = Job::new("dcc_run_recipe");
    job.argv.extend(["run".into(), recipe]);
    job.path(s.root(), "--args", &req::<String>(a, "args")?)?;
    job.run(s, a, |argv| crate::dcc::run(argv).map(|_| json!({})))
}

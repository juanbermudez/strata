//! Fail-closed offline DCC sandbox runner (`WP-O5.5`).

#[cfg(target_os = "macos")]
mod macos;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use strata_spec::dcc::decode_dcc_recipe_v1;

const MIB: u64 = 1 << 20;

enum Error {
    Denied(String),
    Digest(String),
    Unavailable(String),
    #[cfg(target_os = "macos")]
    Limit(&'static str),
}

impl Error {
    fn diagnostic(self) -> String {
        match self {
            Self::Denied(reason) => format!("DCC_NOT_ALLOWED: {reason}"),
            Self::Digest(reason) => format!("DCC_DIGEST_MISMATCH: {reason}"),
            Self::Unavailable(reason) => format!("DCC_SANDBOX_UNAVAILABLE: {reason}"),
            #[cfg(target_os = "macos")]
            Self::Limit(kind) => format!("DCC_NOT_ALLOWED: {kind} limit exceeded"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Denied(error.to_string())
    }
}

type Result<T> = std::result::Result<T, Error>;

fn sandbox_available() -> bool {
    #[cfg(target_os = "macos")]
    return macos::available();
    #[cfg(not(target_os = "macos"))]
    false
}

/// CLI entry point for offline discovery and pinned recipe execution.
pub fn run(args: &[&str]) -> std::result::Result<(), String> {
    match args {
        ["discover"] => discover("blender"),
        ["discover", "--executable", path] if !path.is_empty() => discover(path),
        ["run", id, flags @ ..] => execute(id, flags),
        _ => Err(Error::Denied(
            "expected dcc discover or dcc run <recipe-id>".into(),
        )),
    }
    .map_err(Error::diagnostic)
}

fn discover(path: &str) -> Result<()> {
    let path = Path::new(path);
    let resolved = if path.components().count() == 1 {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(path))
            .find(|file| file.is_file())
    } else {
        None
    };
    let executable = resolved.as_deref().unwrap_or(path);
    println!(
        "{}",
        json!({
            "executable": executable.to_string_lossy(),
            "exists": executable.is_file(),
            "sandbox_available": sandbox_available(),
            "network_access": false,
        })
    );
    Ok(())
}

fn checked_path(name: &str, path: &str, directory: bool) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    for part in path.ancestors() {
        if part.is_symlink() {
            #[cfg(target_os = "macos")]
            if part != path && (part == Path::new("/tmp") || part == Path::new("/var")) {
                continue;
            }
            return Err(Error::Denied(format!("{name} contains a symlink")));
        }
    }
    let path = path.canonicalize()?;
    let expected_type = if directory {
        path.is_dir()
    } else {
        path.is_file()
    };
    if !expected_type
        || path
            .to_str()
            .is_none_or(|s| s.contains(['"', '\\']) || s.chars().any(char::is_control))
    {
        return Err(Error::Denied(format!("invalid {name}")));
    }
    Ok(path)
}

fn verify(path: &Path, expected: &str) -> Result<()> {
    let mut digest = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut digest)?;
    if format!("{:x}", digest.finalize()) != expected {
        return Err(Error::Digest(path.display().to_string()));
    }
    Ok(())
}

fn forbidden(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    [
        "http://", "https://", "ftp://", "ws://", "wss://", "file://", "ssh://", "tcp://",
        "udp://", "unix://", ".sock", ";", "&&", "||", "`", "$(", "\0", "\\0",
    ]
    .iter()
    .any(|token| lower.contains(token))
}

/// Inspect every decoded string, including shadowed values under duplicate JSON keys.
fn validate_request(raw: &str) -> Result<()> {
    let invalid = || Error::Denied("invalid or unsafe request JSON".into());
    if forbidden(raw) || !serde_json::from_str::<Value>(raw).is_ok_and(|v| v.is_object()) {
        return Err(invalid());
    }
    let mut rest = raw;
    while let Some(start) = rest.find('"') {
        let token = &rest[start..];
        let mut strings = serde_json::Deserializer::from_str(token).into_iter::<String>();
        let s = strings.next().ok_or_else(invalid)?.map_err(|_| invalid())?;
        rest = &token[strings.byte_offset()..];
        if forbidden(&s)
            || (rest.trim_start().starts_with(':')
                && matches!(
                    s.trim().to_ascii_lowercase().as_str(),
                    "script" | "code" | "python" | "exec" | "eval" | "command" | "shell" | "cmd"
                ))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Limits {
    memory: u64,
    cpu: u64,
    output: u64,
    timeout: u64,
}

struct Job {
    executable: PathBuf,
    script: PathBuf,
    request: PathBuf,
    input: PathBuf,
    output: PathBuf,
}

fn execute(id: &str, mut flags: &[&str]) -> Result<()> {
    let mut options = BTreeMap::new();
    while let Some((&key, tail)) = flags.split_first() {
        if key == "--simulate-no-sandbox" {
            return Err(Error::Unavailable("simulation requested".into()));
        }
        let Some((&value, tail)) = tail.split_first() else {
            return Err(Error::Denied(format!("missing value for {key}")));
        };
        if value.is_empty() || value.starts_with("--") || options.insert(key, value).is_some() {
            return Err(Error::Denied(format!("invalid or duplicate option {key}")));
        }
        flags = tail;
    }
    let mut path = |key, directory| {
        let value = options
            .remove(key)
            .ok_or_else(|| Error::Denied(format!("missing {key}")))?;
        checked_path(key, value, directory)
    };
    let recipe_path = path("--recipe", false)?;
    let job = Job {
        executable: path("--executable", false)?,
        script: path("--script", false)?,
        request: path("--args", false)?,
        input: path("--input-dir", true)?,
        output: path("--out-dir", true)?,
    };
    let mut cap = |key: &str, default: u64, scale: u64| {
        let Some(value) = options.remove(key) else {
            return Ok(default * scale);
        };
        value
            .parse::<u64>()
            .ok()
            .and_then(|v| v.checked_mul(scale))
            .filter(|v| *v < i64::MAX as u64)
            .ok_or_else(|| Error::Denied(format!("invalid {key}")))
    };
    let limits = Limits {
        memory: cap("--max-mem-mb", 2048, MIB)?,
        cpu: cap("--max-cpu-secs", 120, 1)?,
        output: cap("--max-output-bytes", 256 * MIB, 1)?,
        timeout: cap("--timeout-secs", 120, 1)?,
    };
    if [limits.memory, limits.cpu, limits.output, limits.timeout].contains(&0) {
        return Err(Error::Denied("limits must be positive".into()));
    }
    if let Some(key) = options.keys().next() {
        return Err(Error::Denied(format!("unknown option {key}")));
    }
    if job.input.starts_with(&job.output)
        || job.output.starts_with(&job.input)
        || fs::read_dir(&job.output)?.next().is_some()
    {
        return Err(Error::Denied(
            "expected a separate empty scratch directory".into(),
        ));
    }
    let recipe = decode_dcc_recipe_v1("--recipe", &fs::read(recipe_path)?).map_err(|e| {
        if e.path.ends_with("_sha256") {
            Error::Digest(e.to_string())
        } else {
            Error::Denied(e.to_string())
        }
    })?;
    if recipe.recipe_id != id {
        return Err(Error::Digest("recipe ID mismatch".into()));
    }
    validate_request(&fs::read_to_string(&job.request)?)?;
    verify(&job.script, &recipe.script_sha256)?;
    verify(&job.executable, &recipe.executable_sha256)?;
    if !sandbox_available() {
        return Err(Error::Unavailable("offline sandbox probe failed".into()));
    }
    #[cfg(target_os = "macos")]
    return macos::run(job, limits);
    #[cfg(not(target_os = "macos"))]
    Err(Error::Unavailable("unsupported platform".into()))
}

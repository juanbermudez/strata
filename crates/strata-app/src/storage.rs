use std::{
    env,
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{de::DeserializeOwned, Serialize};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Game-agnostic atomic JSON profile / settings store backed by temp-file + rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonProfileStore {
    path: PathBuf,
}

impl JsonProfileStore {
    /// Construct a store targeting an explicit file path.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Resolve a platform-standard user profile path for `app_slug`, honoring an optional
    /// environment variable override when set to a non-empty value.
    pub fn default_app_path(app_slug: &str, env_override: Option<&str>) -> Result<PathBuf, String> {
        validate_slug(app_slug)?;
        if let Some(var_name) = env_override {
            if let Some(raw) = env::var_os(var_name) {
                if !raw.is_empty() {
                    return Ok(PathBuf::from(raw));
                }
            }
        }
        let base = platform_data_dir()?;
        Ok(base.join(app_slug).join("profile.json"))
    }

    /// Convenience constructor combining [`Self::default_app_path`] and [`Self::new`].
    pub fn for_app(app_slug: &str, env_override: Option<&str>) -> Result<Self, String> {
        Ok(Self::new(Self::default_app_path(app_slug, env_override)?))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    /// Load and deserialize the JSON file. Returns `Ok(None)` when the file does not exist yet.
    pub fn load_json<T: DeserializeOwned>(&self) -> Result<Option<T>, String> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(format!("failed to read profile {}: {err}", self.path.display()));
            }
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|err| format!("failed to parse profile {}: {err}", self.path.display()))
    }

    /// Load the JSON file or return `T::default()` if the file does not exist yet.
    pub fn load_json_or_default<T: DeserializeOwned + Default>(&self) -> Result<T, String> {
        Ok(self.load_json()?.unwrap_or_default())
    }

    /// Serialize `value` as pretty JSON and atomically replace the target file via a sibling
    /// temporary file and rename. Creates missing parent directories and never panics on
    /// read-only or inaccessible paths.
    pub fn save_json_atomic<T: Serialize>(&self, value: &T) -> Result<(), String> {
        let mut payload = serde_json::to_vec_pretty(value)
            .map_err(|err| format!("failed to serialize profile JSON: {err}"))?;
        payload.push(b'\n');

        let parent = self
            .path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create profile directory {}: {err}", parent.display()))?;

        let file_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("invalid profile file path {}", self.path.display()))?;

        let tmp_path = unique_temp_path(parent, file_name);
        let write_result = (|| -> Result<(), String> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .map_err(|err| {
                    format!(
                        "failed to create temporary profile {}: {err}",
                        tmp_path.display()
                    )
                })?;
            file.write_all(&payload).map_err(|err| {
                format!(
                    "failed to write temporary profile {}: {err}",
                    tmp_path.display()
                )
            })?;
            let _ = file.sync_all();
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        if let Err(err) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "failed to commit profile {}: {err}",
                self.path.display()
            ));
        }

        Ok(())
    }
}

fn validate_slug(app_slug: &str) -> Result<(), String> {
    if app_slug.is_empty()
        || app_slug == "."
        || app_slug == ".."
        || !app_slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!("invalid application slug: {app_slug:?}"));
    }
    Ok(())
}

fn platform_data_dir() -> Result<PathBuf, String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join("Library/Application Support"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(appdata));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(xdg));
        }
        if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join(".local/share"));
        }
    }
    Err("unable to resolve platform application data directory".to_owned())
}

fn unique_temp_path(parent: &Path, base_name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    parent.join(format!(".{base_name}.{pid}.{nanos}.{seq}.tmp"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = env::temp_dir().join(format!(
                "strata-storage-{label}-{}-{nanos}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    struct SampleProfile {
        operator: String,
        volume_pct: u8,
        presets: Vec<String>,
    }

    #[test]
    fn round_trips_json_atomically_and_leaves_no_temp_files() {
        let dir = TempDirGuard::new("roundtrip");
        let path = dir.0.join("nested").join("settings.json");
        let store = JsonProfileStore::new(&path);

        assert!(!store.exists());
        assert_eq!(store.load_json::<SampleProfile>().unwrap(), None);
        assert_eq!(
            store.load_json_or_default::<SampleProfile>().unwrap(),
            SampleProfile::default()
        );

        let first = SampleProfile {
            operator: "alpha-01".into(),
            volume_pct: 80,
            presets: vec!["default".into(), "night".into()],
        };
        store.save_json_atomic(&first).unwrap();
        assert!(store.exists());
        assert_eq!(store.load_json::<SampleProfile>().unwrap(), Some(first));

        let updated = SampleProfile {
            operator: "alpha-02".into(),
            volume_pct: 55,
            presets: vec!["tactical".into()],
        };
        store.save_json_atomic(&updated).unwrap();
        assert_eq!(store.load_json::<SampleProfile>().unwrap(), Some(updated));

        let entries: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], "settings.json");
    }

    #[test]
    fn corrupt_json_returns_parse_error() {
        let dir = TempDirGuard::new("corrupt");
        let path = dir.0.join("broken.json");
        fs::write(&path, b"{not valid json").unwrap();
        let store = JsonProfileStore::new(&path);
        let err = store.load_json::<SampleProfile>().unwrap_err();
        assert!(err.contains("failed to parse profile"));
    }

    #[test]
    fn default_app_path_honors_override_and_validates_slug() {
        assert!(JsonProfileStore::default_app_path("", None).is_err());
        assert!(JsonProfileStore::default_app_path("../escape", None).is_err());
        assert!(JsonProfileStore::default_app_path("a/b", None).is_err());

        let env_key = "STRATA_TEST_PROFILE_OVERRIDE_PATH";
        let expected = env::temp_dir().join("strata-override-profile.json");
        env::set_var(env_key, &expected);
        let resolved =
            JsonProfileStore::default_app_path("strata-demo", Some(env_key)).unwrap();
        env::remove_var(env_key);
        assert_eq!(resolved, expected);

        let fallback = JsonProfileStore::default_app_path("strata-demo", None).unwrap();
        assert!(fallback.ends_with(Path::new("strata-demo").join("profile.json")));
    }

    #[test]
    fn unwritable_parent_path_returns_error_without_panicking() {
        let dir = TempDirGuard::new("unwritable");
        let blocker = dir.0.join("file_not_dir");
        fs::write(&blocker, b"occupied").unwrap();
        let store = JsonProfileStore::new(blocker.join("profile.json"));
        assert!(store.save_json_atomic(&SampleProfile::default()).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = dir.0.join("locked");
            fs::create_dir(&locked).unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
            let ro_store = JsonProfileStore::new(locked.join("profile.json"));
            let result = ro_store.save_json_atomic(&SampleProfile::default());
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            if env::var("USER").as_deref() != Ok("root") {
                assert!(result.is_err());
            }
        }
    }
}

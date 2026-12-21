//! Stage validated immutable blobs before publishing one complete manifest.

use super::{
    identity::{check_id, product_id},
    lock::{check_generation, CACHE, CANDIDATE},
    Result,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use strata_asset::{read_str2, ReadProfile};
use strata_spec::assets::{encode_asset_lock_v1, AssetLockEntryV1, AssetLockV1, LicenseClass};

pub struct Product {
    pub asset_id: String,
    pub bytes: Vec<u8>,
    pub build_key_sha256: String,
    pub target: String,
    pub license_classes: Vec<LicenseClass>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashPoint {
    TempWritten,
    Validated,
    Hashed,
    BlobInstalled,
    GenerationChecked,
    LockStaged,
    LockPublished,
}

impl CrashPoint {
    fn reached(self, inject: Option<Self>) -> Result<()> {
        if inject == Some(self) {
            return Err(format!("injected crash at {self:?}").into());
        }
        Ok(())
    }
}

struct Temp(PathBuf);

impl Temp {
    fn write(dir: &Path, bytes: &[u8]) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".cook-{}-{id}.tmp", std::process::id()));
            match options.open(&path) {
                Ok(mut file) => {
                    let temp = Self(path);
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    return Ok(temp);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn publish(mut self, destination: &Path) -> io::Result<()> {
        fs::rename(&self.0, destination)?;
        self.0.clear();
        #[cfg(unix)]
        File::open(destination.parent().expect("publication directory"))?.sync_all()?;
        Ok(())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            drop(fs::remove_file(&self.0));
        }
    }
}

/// Lock a stable inode, never the candidate inode that rename replaces.
/// The OS releases this guard even if the worker exits mid-publication.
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
        .map_err(|e| {
            if e.raw_os_error() == Some(32) {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "ASSET_LOCK_RACE: concurrent publisher",
                )
            } else {
                e
            }
        })
}

pub fn install(
    root: &Path,
    expected: u64,
    products: Vec<Product>,
    crash: Option<CrashPoint>,
) -> Result<AssetLockV1> {
    check_generation(root, expected)?;
    let mut lock = AssetLockV1 {
        schema: "strata.assets.lock.v1".into(),
        generation: expected.checked_add(1).ok_or("lock generation exhausted")?,
        assets: Vec::with_capacity(products.len()),
    };
    let cache = root.join(CACHE);
    fs::create_dir_all(&cache)?;
    for product in products {
        check_id(&product.asset_id)?;
        let temp = Temp::write(&cache, &product.bytes)?;
        CrashPoint::TempWritten.reached(crash)?;
        let bytes = fs::read(&temp.0)?;
        read_str2(&bytes, ReadProfile::Web)?;
        CrashPoint::Validated.reached(crash)?;
        let id = product_id(&product.asset_id, &bytes);
        CrashPoint::Hashed.reached(crash)?;
        let dest = cache.join(format!("{id}.str2"));
        if dest.try_exists()? {
            if fs::read(&dest)? != bytes {
                return Err(format!("corrupt cached product {id}").into());
            }
        } else {
            temp.publish(&dest)?;
        }
        CrashPoint::BlobInstalled.reached(crash)?;
        lock.assets.push(AssetLockEntryV1 {
            asset_id: product.asset_id,
            product: id,
            build_key_sha256: product.build_key_sha256,
            target: product.target,
            license_classes: product.license_classes,
            qa_receipt_sha256: None,
        });
    }
    let _guard = writer_guard(&cache)?;
    check_generation(root, expected)?;
    CrashPoint::GenerationChecked.reached(crash)?;
    let temp = Temp::write(root, &encode_asset_lock_v1(&lock)?)?;
    CrashPoint::LockStaged.reached(crash)?;
    temp.publish(&root.join(CANDIDATE))?;
    CrashPoint::LockPublished.reached(crash)?;
    Ok(lock)
}

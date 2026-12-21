//! Seatbelt launch and process-group supervision on Darwin.

use super::{Error, Job, Limits, Result};
use std::{
    fs,
    io::{self, Read},
    os::unix::{
        fs::MetadataExt,
        io::AsRawFd,
        process::{CommandExt, ExitStatusExt},
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const SANDBOX: &str = "/usr/bin/sandbox-exec";
const BASE: &str = r#"(version 1)
(deny default)
(deny network*)
(deny syscall-unix (syscall-number SYS_setpgid SYS_setsid SYS_posix_spawn))
(allow sysctl-read process-fork)
(allow file-read* (literal "/") (literal "/dev/null"))
(allow file-read* file-map-executable (subpath "/usr/lib") (subpath "/System/Library"))
(allow file-write-data (literal "/dev/null"))
"#;

fn command(executable: &Path, extra: &str) -> Command {
    let profile = format!(
        r#"{BASE}
(allow process-exec file-read* file-map-executable (literal "{}"))
{extra}"#,
        executable.display()
    );
    let mut cmd = Command::new(SANDBOX);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .args(["-p", &profile, "--"])
        .arg(executable);
    cmd
}

pub(super) fn available() -> bool {
    command(Path::new("/usr/bin/true"), "")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(super) fn run(job: Job, limits: Limits) -> Result<()> {
    let rules = format!(
        r#"(allow file-read* (subpath "{}") (literal "{}") (literal "{}") (subpath "{}"))
(allow file-write* (subpath "{}"))
(deny file-link)
(deny file-write-create (vnode-type SYMLINK) (vnode-type SOCKET))"#,
        job.input.display(),
        job.script.display(),
        job.request.display(),
        job.output.display(),
        job.output.display(),
    );
    let mut cmd = command(&job.executable, &rules);
    cmd.current_dir(&job.output)
        .env("HOME", &job.output)
        .env("TMPDIR", &job.output)
        .args([
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--python-exit-code",
            "1",
            "--python",
        ])
        .arg(&job.script)
        .args(["--", "--request"])
        .arg(&job.request)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let address_space = task_info(std::process::id() as i32)?.virtual_size;
    unsafe {
        cmd.pre_exec(move || {
            if setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            let ram = limits.memory;
            if setrlimit(RLIMIT_AS, &[ram, ram]) != 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::InvalidInput {
                    return Err(err);
                }
                let ceiling = address_space.saturating_add(ram);
                if setrlimit(RLIMIT_AS, &[ceiling, ceiling]) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            for (resource, value) in [
                (RLIMIT_CPU, limits.cpu),
                (RLIMIT_FSIZE, limits.output),
                (RLIMIT_CORE, 0),
            ] {
                if setrlimit(resource, &[value, value]) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| Error::Unavailable(e.to_string()))?;
    let result = supervise(&mut child, &job.output, limits);
    if result.is_err() {
        kill_group(&child);
        child.wait()?;
    }
    result
}

const RLIMIT_CPU: i32 = 0;
const RLIMIT_FSIZE: i32 = 1;
const RLIMIT_CORE: i32 = 4;
const RLIMIT_AS: i32 = 5;
const SIGKILL: i32 = 9;
const SIGXCPU: i32 = 24;
const SIGXFSZ: i32 = 25;
const F_SETFL: i32 = 4;
const O_NONBLOCK: i32 = 4;
const PROC_PGRP_ONLY: u32 = 2;
const PROC_PIDTASKINFO: i32 = 4;

/// Darwin sys/proc_info.h proc_taskinfo, resident size in bytes.
#[repr(C)]
#[derive(Default)]
struct TaskInfo {
    virtual_size: u64,
    resident_size: u64,
    times: [u64; 4],
    counters: [i32; 12],
}

unsafe extern "C" {
    fn setpgid(pid: i32, pgid: i32) -> i32;
    fn setrlimit(resource: i32, limits: *const [u64; 2]) -> i32;
    fn killpg(pgid: i32, signal: i32) -> i32;
    fn fcntl(fd: i32, operation: i32, ...) -> i32;
    fn proc_listpids(kind: u32, group: u32, buffer: *mut i32, bytes: i32) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut TaskInfo, bytes: i32) -> i32;
}

fn kill_group(child: &Child) {
    unsafe { killpg(child.id() as i32, SIGKILL) };
}

fn task_info(pid: i32) -> io::Result<TaskInfo> {
    let mut info = TaskInfo::default();
    let size = size_of::<TaskInfo>() as i32;
    if unsafe { proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &mut info, size) } != size {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Darwin can reject RLIMIT_AS below its inherited virtual mappings.
/// Bound resident bytes independently of that address-space reservation.
fn check_memory(group: u32, cap: u64) -> Result<()> {
    let mut pids = [0; 1024];
    let bytes = size_of_val(&pids) as i32;
    let n = unsafe { proc_listpids(PROC_PGRP_ONLY, group, pids.as_mut_ptr(), bytes) };
    if n < 0 || n >= bytes {
        return Err(Error::Unavailable("cannot enumerate process group".into()));
    }
    let mut total = 0u64;
    for &pid in &pids[..n as usize / size_of::<i32>()] {
        let info = match task_info(pid) {
            Ok(info) => info,
            Err(e) if e.raw_os_error() == Some(3) => continue,
            Err(e) => {
                return Err(Error::Unavailable(format!(
                    "cannot measure process memory: {e}"
                )))
            }
        };
        total = total.saturating_add(info.resident_size);
        if total > cap {
            return Err(Error::Limit("memory"));
        }
    }
    Ok(())
}

fn output_size(root: &Path, mut total: u64, cap: u64) -> Result<()> {
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if meta.is_dir() {
                dirs.push(entry.path());
            } else if meta.is_file() && meta.nlink() == 1 {
                total = total.saturating_add(meta.len());
                if total > cap {
                    return Err(Error::Limit("output byte"));
                }
            } else {
                return Err(Error::Denied("invalid scratch entry".into()));
            }
        }
    }
    Ok(())
}

fn nonblocking(pipe: &impl AsRawFd) -> Result<()> {
    if unsafe { fcntl(pipe.as_raw_fd(), F_SETFL, O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn drain(pipe: &mut impl Read, count: &mut u64, cap: u64) -> Result<bool> {
    let mut buffer = [0; 16384];
    for _ in 0..8 {
        match pipe.read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(n) => {
                *count = count.saturating_add(n as u64);
                if *count > cap {
                    return Err(Error::Limit("output byte"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(false)
}

fn supervise(child: &mut Child, output: &Path, limits: Limits) -> Result<()> {
    let start = Instant::now();
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Unavailable("missing stdout".into()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::Unavailable("missing stderr".into()))?;
    nonblocking(&stdout)?;
    nonblocking(&stderr)?;
    let mut count = 0;
    let mut status = None;
    loop {
        if start.elapsed() >= Duration::from_secs(limits.timeout) {
            return Err(Error::Limit("wall timeout"));
        }
        if status.is_none() {
            status = child.try_wait()?;
            if status.is_some() {
                kill_group(child);
            } else {
                check_memory(child.id(), limits.memory)?;
            }
        }
        let out_done = drain(&mut stdout, &mut count, limits.output)?;
        let err_done = drain(&mut stderr, &mut count, limits.output)?;
        output_size(output, count, limits.output)?;
        if let Some(exit) = status {
            if out_done && err_done {
                return match exit.signal() {
                    Some(SIGXCPU) => Err(Error::Limit("CPU")),
                    Some(SIGXFSZ) => Err(Error::Limit("output byte")),
                    _ if exit.success() => Ok(()),
                    _ => Err(Error::Denied(format!("sandbox exited with {exit}"))),
                };
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

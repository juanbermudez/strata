use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
};

const MOCK: &str = r#"
use std::{env, fs, net::TcpStream, path::PathBuf, thread::sleep, time::Duration};

#[cfg(target_os = "macos")]
fn check_spawn_denied(executable: &str) {
    use std::{ffi::{c_char, c_void, CString}, ptr};

    type Attr = *mut c_void;
    const POSIX_SPAWN_SETPGROUP: i16 = 0x0002;
    const POSIX_SPAWN_SETSID: i16 = 0x0400;
    const EPERM: i32 = 1;
    const ECHILD: i32 = 10;
    const WNOHANG: i32 = 1;
    unsafe extern "C" {
        fn posix_spawnattr_init(attr: *mut Attr) -> i32;
        fn posix_spawnattr_setflags(attr: *mut Attr, flags: i16) -> i32;
        fn posix_spawnattr_setpgroup(attr: *mut Attr, group: i32) -> i32;
        fn posix_spawnattr_destroy(attr: *mut Attr) -> i32;
        fn posix_spawn(pid: *mut i32, path: *const c_char, actions: *const c_void,
                       attr: *const Attr, argv: *const *const c_char, envp: *const *const c_char) -> i32;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    }

    let path = CString::new(executable).unwrap();
    let argv = [path.as_ptr(), c"probe".as_ptr(), ptr::null()];
    let envp = [ptr::null()];
    for flag in [POSIX_SPAWN_SETSID, POSIX_SPAWN_SETPGROUP] {
        let mut attr = ptr::null_mut();
        let mut pid = 0;
        unsafe {
            assert_eq!(posix_spawnattr_init(&mut attr), 0);
            assert_eq!(posix_spawnattr_setflags(&mut attr, flag), 0);
            assert_eq!(posix_spawnattr_setpgroup(&mut attr, 0), 0);
            let rc = posix_spawn(&mut pid, path.as_ptr(), ptr::null(), &attr,
                                 argv.as_ptr(), envp.as_ptr());
            if rc == 0 {
                assert_eq!(waitpid(pid, ptr::null_mut(), 0), pid);
            }
            assert_eq!(posix_spawnattr_destroy(&mut attr), 0);
            assert_eq!(rc, EPERM, "posix_spawn flag {flag:#x}");
            assert_eq!(waitpid(-1, ptr::null_mut(), WNOHANG), -1);
            assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(ECHILD));
        }
    }
}

fn main() {
    let args: Vec<_> = env::args().collect();
    if args.get(1).is_some_and(|s| s == "probe") {
        return;
    }
    if args.get(1).is_some_and(|s| s == "child") {
        sleep(Duration::from_secs(30));
        return;
    }
    let out = PathBuf::from(env::var("HOME").unwrap());
    let root = out.parent().unwrap();
    let input = root.join("input");
    assert_eq!(args, [
        root.join("mock").to_str().unwrap(), "--background", "--factory-startup",
        "--disable-autoexec", "--python-exit-code", "1", "--python",
        root.join("recipe.py").to_str().unwrap(), "--", "--request",
        root.join("args.json").to_str().unwrap(),
    ]);
    assert_eq!(fs::read_to_string(&args[7]).unwrap(), "approved");
    assert_eq!(fs::read_to_string(input.join("source")).unwrap(), "source");
    let request = fs::read_to_string(&args[10]).unwrap();
    let mode = request.strip_prefix("{\"mode\":\"").unwrap().strip_suffix("\"}").unwrap();
    let result = out.join("result");
    match mode {
        "write_output" => fs::write(result, "fixed argv").unwrap(),
        "check_env" => {
            assert_eq!(env::var("TMPDIR").unwrap(), out.to_str().unwrap());
            assert_eq!(env::var("LC_ALL").unwrap(), "C");
            assert_eq!(env::var("PATH").unwrap(), "/usr/bin:/bin");
            let mut keys: Vec<_> = env::vars().map(|(k,_)| k).collect();
            keys.sort();
            fs::write(result, keys.join(",")).unwrap();
        }
        "write_input_forbidden" => {
            for path in [input.join("source"), input.join("new"), root.join("escape"),
                        root.join("args.json"), root.join("recipe.py")] {
                assert_eq!(fs::write(path, "changed").unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
            }
            assert!(fs::read(root.join("recipe.json")).is_err());
            fs::write(result, "denied").unwrap();
        }
        "network_forbidden" => {
            let addr = fs::read_to_string(input.join("listener")).unwrap();
            let err = TcpStream::connect(addr.parse::<std::net::SocketAddr>().unwrap()).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
            fs::write(result, "denied").unwrap();
        }
        "exceed_output" => {
            fs::create_dir(out.join("nested")).unwrap();
            fs::write(result, [0; 800]).unwrap();
            fs::write(out.join("nested/more"), [0; 800]).unwrap();
            sleep(Duration::from_secs(30));
        }
        "exceed_pipes" => {
            print!("{}", "a".repeat(700));
            eprint!("{}", "b".repeat(700));
        }
        "exceed_memory" => {
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(64 << 20).is_err() {
                std::process::exit(42);
            }
            bytes.resize(64 << 20, 42u8);
            fs::write(result, "allocated").unwrap();
            sleep(Duration::from_secs(30));
            std::hint::black_box(bytes);
        }
        "exceed_cpu" => loop { std::hint::spin_loop(); },
        #[cfg(target_os = "macos")]
        "spawn_new_session" => {
            check_spawn_denied(&args[0]);
            fs::write(result, "denied").unwrap();
        }
        "sleep_with_child" => {
            #[cfg(unix)]
            {
                use std::{ffi::{c_char, CString}, ptr};
                unsafe extern "C" {
                    fn fork() -> i32;
                    fn execv(path: *const c_char, argv: *const *const c_char) -> i32;
                    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
                    fn _exit(status: i32) -> !;
                }
                let path = CString::new(args[0].as_str()).unwrap();
                let arg1 = c"child";
                let argv = [path.as_ptr(), arg1.as_ptr(), ptr::null()];
                let pid = unsafe { fork() };
                assert!(pid >= 0, "fork failed");
                if pid == 0 {
                    unsafe {
                        execv(path.as_ptr(), argv.as_ptr());
                        _exit(127);
                    }
                }
                fs::write(result, pid.to_string()).unwrap();
                let mut status = 0;
                unsafe { assert_eq!(waitpid(pid, &mut status, 0), pid) };
            }
            #[cfg(not(unix))]
            {
                let mut child = std::process::Command::new(&args[0]).arg("child").spawn().unwrap();
                fs::write(result, child.id().to_string()).unwrap();
                child.wait().unwrap();
            }
        }
        _ => panic!("unknown mode"),
    }
}
"#;

fn cli() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_strata"));
    cmd.arg("dcc")
        .env("AWS_SECRET_ACCESS_KEY", "hidden")
        .env("OPENAI_API_KEY", "hidden")
        .env("STRATA_PRIVATE", "hidden");
    cmd
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(mode: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        static BINARY: OnceLock<Vec<u8>> = OnceLock::new();
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "strata dcc {}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root.clone());
        for dir in ["input", "out"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        let binary = BINARY.get_or_init(|| {
            fs::write(root.join("mock.rs"), MOCK).unwrap();
            let build = Command::new("rustc")
                .current_dir(&root)
                .args(["--edition=2021", "mock.rs", "-o", "compiled"])
                .output()
                .unwrap();
            assert!(
                build.status.success(),
                "{}",
                String::from_utf8_lossy(&build.stderr)
            );
            fs::read(root.join("compiled")).unwrap()
        });
        fs::write(root.join("mock"), binary).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join("mock"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(root.join("input/source"), "source").unwrap();
        fs::write(root.join("recipe.py"), "approved").unwrap();
        fs::write(root.join("args.json"), json!({"mode":mode}).to_string()).unwrap();
        let recipe = json!({
            "schema":"strata.dcc_recipe.v1", "recipe_id":"mock",
            "executable_sha256":format!("{:x}",Sha256::digest(binary)),
            "script_sha256":format!("{:x}",Sha256::digest(b"approved")),
            "args_schema_version":1,"read_only_inputs":["source"],"scratch_outputs":["result"]
        });
        fs::write(root.join("recipe.json"), recipe.to_string()).unwrap();
        fixture
    }

    fn run(&self, flags: &[&str]) -> Output {
        cli()
            .current_dir(&self.0)
            .args([
                "run",
                "mock",
                "--recipe",
                "recipe.json",
                "--args",
                "args.json",
                "--executable",
                "mock",
                "--script",
                "recipe.py",
                "--input-dir",
                "input",
                "--out-dir",
                "out",
            ])
            .args(flags)
            .output()
            .unwrap()
    }

    fn reject(&self, flags: &[&str], code: &str) {
        let output = self.run(flags);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(code),
            "{output:?}"
        );
    }

    #[cfg(target_os = "macos")]
    fn success(&self) -> String {
        let output = self.run(&[]);
        assert!(output.status.success(), "{output:?}");
        fs::read_to_string(self.0.join("out/result")).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn discover_reports_offline_without_running_target() {
    let fixture = Fixture::new("write_output");
    let bin = fixture.0.join("mock");
    let output = cli()
        .args(["discover", "--executable"])
        .arg(&bin)
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["executable"], bin.to_str().unwrap());
    assert_eq!(report["exists"], true);
    assert_eq!(report["sandbox_available"], cfg!(target_os = "macos"));
    assert_eq!(report["network_access"], false);
    let missing = cli()
        .args(["discover", "--executable"])
        .arg(fixture.0.join("missing"))
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&missing.stdout).unwrap()["exists"],
        false
    );
}

#[test]
fn rejects_modified_pins_and_wrong_recipe() {
    for file in ["mock", "recipe.py", "recipe.json"] {
        let fixture = Fixture::new("write_output");
        let path = fixture.0.join(file);
        if file == "recipe.json" {
            let mut recipe: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            recipe["recipe_id"] = json!("other");
            fs::write(path, recipe.to_string()).unwrap();
        } else {
            fs::write(path, "modified").unwrap();
        }
        fixture.reject(&[], "DCC_DIGEST_MISMATCH");
    }
}

#[test]
fn fails_closed_without_sandbox() {
    let fixture = Fixture::new("write_output");
    fixture.reject(&["--simulate-no-sandbox"], "DCC_SANDBOX_UNAVAILABLE");
    #[cfg(not(target_os = "macos"))]
    fixture.reject(&[], "DCC_SANDBOX_UNAVAILABLE");
    assert!(!fixture.0.join("out/result").exists());
}

#[test]
fn rejects_unsafe_requests_recursively() {
    let fixture = Fixture::new("write_output");
    for raw in [
        "[]",
        "invalid",
        r#"{"nested":[{"url":"https://example.invalid"}]}"#,
        r#"{"x":"HTTp:\/\/example.invalid"}"#,
        r#"{"x":"unix:///tmp/a"}"#,
        r#"{"x":"local.sock"}"#,
        r#"{"x":"\u0060id\u0060","x":""}"#,
        r#"{"x":[{"\u0070ython":"x"}]}"#,
        r#"{"script":"x"}"#,
        r#"{"x":"a;b"}"#,
        r#"{"x":"a&&b"}"#,
        r#"{"x":"a||b"}"#,
        r#"{"x":"$(id)"}"#,
        r#"{"x":"a\u0000b"}"#,
    ] {
        fs::write(fixture.0.join("args.json"), raw).unwrap();
        fixture.reject(&[], "DCC_NOT_ALLOWED");
    }
}

#[cfg(unix)]
#[test]
fn rejects_symlinks_and_nonempty_scratch() {
    let fixture = Fixture::new("write_output");
    for file in ["mock", "recipe.py", "input", "out"] {
        let path = fixture.0.join(file);
        let target = fixture.0.join("renamed");
        fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        fixture.reject(&[], "symlink");
        fs::remove_file(&path).unwrap();
        fs::rename(target, path).unwrap();
    }
    fs::hard_link(fixture.0.join("input/source"), fixture.0.join("out/result")).unwrap();
    fixture.reject(&[], "scratch");
}

#[cfg(target_os = "macos")]
mod seatbelt {
    use super::*;
    use std::{thread, time::Duration};

    #[test]
    fn writes_scratch_with_exact_fixed_argv() {
        assert_eq!(Fixture::new("write_output").success(), "fixed argv");
    }

    #[test]
    fn inherits_no_secrets() {
        assert_eq!(
            Fixture::new("check_env").success(),
            "HOME,LC_ALL,PATH,TMPDIR"
        );
    }

    #[test]
    fn input_and_outside_writes_are_denied() {
        let fixture = Fixture::new("write_input_forbidden");
        assert_eq!(fixture.success(), "denied");
        assert_eq!(
            fs::read_to_string(fixture.0.join("input/source")).unwrap(),
            "source"
        );
        assert!(!fixture.0.join("escape").exists());
    }

    #[test]
    fn loopback_connection_is_denied() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let fixture = Fixture::new("network_forbidden");
        fs::write(
            fixture.0.join("input/listener"),
            listener.local_addr().unwrap().to_string(),
        )
        .unwrap();
        assert_eq!(fixture.success(), "denied");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn limits_nested_files_and_pipes() {
        for mode in ["exceed_output", "exceed_pipes"] {
            Fixture::new(mode).reject(
                &["--max-output-bytes", "1024", "--timeout-secs", "5"],
                "output byte",
            );
        }
    }

    #[test]
    fn limits_memory() {
        let output =
            Fixture::new("exceed_memory").run(&["--max-mem-mb", "32", "--timeout-secs", "5"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success()
                && (stderr.contains("memory limit") || stderr.contains("exit status: 42")),
            "{output:?}"
        );
    }

    #[test]
    fn limits_cpu() {
        Fixture::new("exceed_cpu").reject(
            &["--max-cpu-secs", "1", "--timeout-secs", "10"],
            "CPU limit",
        );
    }

    #[test]
    fn denies_spawn_into_new_session_or_process_group() {
        assert_eq!(Fixture::new("spawn_new_session").success(), "denied");
    }

    #[test]
    fn timeout_kills_grandchild() {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        let fixture = Fixture::new("sleep_with_child");
        fixture.reject(&["--timeout-secs", "1"], "wall timeout");
        let pid = fs::read_to_string(fixture.0.join("out/result"))
            .unwrap()
            .parse::<i32>()
            .unwrap();
        for _ in 0..100 {
            if unsafe { kill(pid, 0) } == -1 {
                assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(3));
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("grandchild {pid} survived timeout");
    }
}

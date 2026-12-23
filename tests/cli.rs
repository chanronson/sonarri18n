use sonarri18n::cli::{parse_cli, CliCommand};
use sonarri18n::config::{load_check_config, load_config_with_env};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;
const UND_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"und"}}]}"#;

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fake_ffprobe(dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("ffprobe");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then\n  echo \"ffprobe version test\"\n  exit 0\nfi\ncat <<'SONARRI_FFPROBE_EOF'\n{body}\nSONARRI_FFPROBE_EOF\n"
    );
    std::fs::write(&path, script).unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).unwrap();
    path
}

fn with_ffprobe_path(dir: &Path) -> String {
    let current = std::env::var("PATH").unwrap_or_default();
    format!("{}:{}", dir.display(), current)
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
fn version_subcommand_prints_crate_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_sonarri18n"))
        .arg("version")
        .output()
        .expect("run sonarri18n version");

    assert!(
        output.status.success(),
        "version exited with {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("utf8 stdout"),
        format!("{}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn no_args_parses_run_not_version() {
    assert_eq!(parse_cli(&[]).unwrap(), CliCommand::Run);
    assert_eq!(parse_cli(&["version".into()]).unwrap(), CliCommand::Version);
}

#[test]
fn run_does_not_print_version() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let port = free_port();
    std::fs::write(
        &config,
        format!(
            "[server]\nhost = \"127.0.0.1\"\nport = {port}\n\n\
             [[instances]]\nkind = \"sonarr\"\nname = \"sonarr-main\"\n\
             base_url = \"http://127.0.0.1:9\"\napi_key_env = \"SONARR_API_KEY\"\n"
        ),
    )
    .unwrap();

    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_sonarri18n"))
            .env("SONARRI18N_CONFIG", &config)
            .env("SONARRI18N_PORT", port.to_string())
            .env("SONARRI18N_DB_PATH", dir.path().join("ledger.db"))
            .env("SONARR_API_KEY", "secret-key")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    let mut served = false;
    for _ in 0..80 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            served = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(served, "run did not start the HTTP server");
    assert!(child.0.try_wait().unwrap().is_none(), "run exited early");
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let mut stdout = String::new();
    child
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    assert!(
        !stdout.contains(env!("CARGO_PKG_VERSION")),
        "run must not print the version: {stdout}"
    );
    for line in stdout.lines() {
        assert!(
            serde_json::from_str::<serde_json::Value>(line).is_ok(),
            "run stdout must be tracing JSON: {line}"
        );
    }
}

#[test]
fn check_cli_contract_and_no_ledger_writes() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("show.mkv");
    std::fs::write(&media, b"fake-mkv").unwrap();
    let bin = env!("CARGO_BIN_EXE_sonarri18n");
    let path = media.to_string_lossy().into_owned();

    // Missing config file => defaults; no instances or secrets needed.
    let missing_config = dir.path().join("does-not-exist.toml");
    let pass_dir = tempfile::tempdir().unwrap();
    fake_ffprobe(pass_dir.path(), ENG_AUDIO);
    let pass_path = with_ffprobe_path(pass_dir.path());

    let output = Command::new(bin)
        .args(["check", "--path", &path, "--expected", "en"])
        .env("SONARRI18N_CONFIG", &missing_config)
        .env("PATH", &pass_path)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["verdict"], "Pass");
    assert_eq!(json["reason"], "ok");
    assert_eq!(json["evidence_source"], "probe");
    assert_eq!(json["expected"], serde_json::json!(["en"]));
    assert_eq!(json["audio"], serde_json::json!(["en"]));
    assert_eq!(json["subtitles"], serde_json::json!([]));
    assert_eq!(json["path"], path);
    assert!(json["corroboration"].is_object());

    // Fail => exit 1; Unknown => exit 2.
    let fail_dir = tempfile::tempdir().unwrap();
    fake_ffprobe(fail_dir.path(), JPN_AUDIO);
    let output = Command::new(bin)
        .args(["check", &path, "--expected", "en,fr"])
        .env("SONARRI18N_CONFIG", &missing_config)
        .env("PATH", with_ffprobe_path(fail_dir.path()))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["verdict"], "Fail");
    assert_eq!(json["expected"], serde_json::json!(["en", "fr"]));

    let unknown_dir = tempfile::tempdir().unwrap();
    fake_ffprobe(unknown_dir.path(), UND_AUDIO);
    let output = Command::new(bin)
        .args(["check", "--path", &path, "--expected", "en"])
        .env("SONARRI18N_CONFIG", &missing_config)
        .env("PATH", with_ffprobe_path(unknown_dir.path()))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["verdict"], "Unknown");

    // --mode defaults config / any; explicit invalid mode => exit 3.
    let cfg = dir.path().join("check.toml");
    std::fs::write(&cfg, "[engine]\ncheck_mode = \"subtitles\"\n").unwrap();
    let output = Command::new(bin)
        .args(["check", "--path", &path, "--expected", "en"])
        .env("SONARRI18N_CONFIG", &cfg)
        .env("PATH", &pass_path)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "subtitles-only check has no subtitle evidence => Unknown"
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["verdict"], "Unknown");

    let output = Command::new(bin)
        .args([
            "check",
            "--path",
            &path,
            "--expected",
            "en",
            "--mode",
            "bogus",
        ])
        .env("SONARRI18N_CONFIG", &missing_config)
        .env("PATH", &pass_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));

    // allow_filename_fallback=false => corroboration omitted.
    let cfg_no_corrob = dir.path().join("no-corrob.toml");
    std::fs::write(&cfg_no_corrob, "[probe]\nallow_filename_fallback = false\n").unwrap();
    let output = Command::new(bin)
        .args(["check", "--path", &path, "--expected", "en"])
        .env("SONARRI18N_CONFIG", &cfg_no_corrob)
        .env("PATH", &pass_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!json.as_object().unwrap().contains_key("corroboration"));

    // Usage / config errors => exit 3.
    for args in [
        vec!["check", "--path", &path, &path, "--expected", "en"],
        vec!["check", "--path", &path],
        vec!["check", "--path", &path, "--expected", "und"],
        vec!["check", "--path", &path, "--expected", ""],
    ] {
        let output = Command::new(bin)
            .args(&args)
            .env("SONARRI18N_CONFIG", &missing_config)
            .env("PATH", &pass_path)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "args: {args:?}");
    }

    let malformed = dir.path().join("malformed.toml");
    std::fs::write(&malformed, "[probe]\ntimeout_secs = \"bad\"\n").unwrap();
    let output = Command::new(bin)
        .args(["check", "--path", &path, "--expected", "en"])
        .env("SONARRI18N_CONFIG", &malformed)
        .env("PATH", &pass_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3), "malformed config => exit 3");

    // Unreachable media path is a probe Unknown (exit 2), not a usage error.
    let output = Command::new(bin)
        .args(["check", "--path", "/no/such/file.mkv", "--expected", "en"])
        .env("SONARRI18N_CONFIG", &missing_config)
        .env("PATH", &pass_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));

    // No database file was opened or written.
    assert!(std::fs::read_dir(dir.path()).unwrap().all(|entry| !entry
        .unwrap()
        .path()
        .extension()
        .is_some_and(|ext| ext == "db")));
}

#[test]
fn healthcheck_uses_config_port_env_override_and_fallback() {
    let bin = env!("CARGO_BIN_EXE_sonarri18n");
    let dir = tempfile::tempdir().unwrap();
    let running = Arc::new(AtomicBool::new(true));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let flag = running.clone();
    let server = thread::spawn(move || {
        for stream in listener.incoming() {
            if !flag.load(Ordering::SeqCst) {
                break;
            }
            if let Ok(mut stream) = stream {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
            }
        }
    });

    let cfg = dir.path().join("health.toml");
    std::fs::write(&cfg, format!("[server]\nport = {port}\n")).unwrap();
    let output = Command::new(bin)
        .arg("healthcheck")
        .env("SONARRI18N_CONFIG", &cfg)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));

    // SONARRI18N_PORT overrides config port; dead port => 1.
    let output = Command::new(bin)
        .arg("healthcheck")
        .env("SONARRI18N_CONFIG", &cfg)
        .env("SONARRI18N_PORT", free_port().to_string())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));

    // Missing config + env override => 0 (fallback base port overridden by env).
    let missing = dir.path().join("missing.toml");
    let output = Command::new(bin)
        .arg("healthcheck")
        .env("SONARRI18N_CONFIG", &missing)
        .env("SONARRI18N_PORT", port.to_string())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));

    // Missing config and no port => attempts 8080 fallback, fails when nothing listens.
    let output = Command::new(bin)
        .arg("healthcheck")
        .env("SONARRI18N_CONFIG", &missing)
        .env_remove("SONARRI18N_PORT")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));

    running.store(false, Ordering::SeqCst);
    let _ = std::net::TcpStream::connect(("127.0.0.1", port));
    server.join().unwrap();
}

#[test]
fn run_requires_secret_but_check_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("secret.toml");
    let config_text = format!(
        "[server]\nhost = \"127.0.0.1\"\nport = {}\n\n\
         [[instances]]\nkind = \"sonarr\"\nname = \"sonarr-main\"\n\
         base_url = \"http://127.0.0.1:9\"\napi_key_env = \"SONARR_API_KEY\"\n",
        free_port()
    );
    std::fs::write(&cfg, config_text).unwrap();
    let media = dir.path().join("show.mkv");
    std::fs::write(&media, b"fake-mkv").unwrap();
    let probe_dir = tempfile::tempdir().unwrap();
    fake_ffprobe(probe_dir.path(), ENG_AUDIO);

    let mut env = HashMap::new();
    env.insert(
        "SONARRI18N_CONFIG".to_string(),
        cfg.to_string_lossy().into_owned(),
    );
    assert!(load_config_with_env(&env).is_err());
    assert!(load_check_config(&env).is_ok());

    let output = Command::new(env!("CARGO_BIN_EXE_sonarri18n"))
        .env("SONARRI18N_CONFIG", &cfg)
        .env_remove("SONARR_API_KEY")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("SONARR_API_KEY"), "stderr: {stderr}");

    let output = Command::new(env!("CARGO_BIN_EXE_sonarri18n"))
        .args([
            "check",
            "--path",
            &media.to_string_lossy(),
            "--expected",
            "en",
        ])
        .env("SONARRI18N_CONFIG", &cfg)
        .env("PATH", with_ffprobe_path(probe_dir.path()))
        .env_remove("SONARR_API_KEY")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

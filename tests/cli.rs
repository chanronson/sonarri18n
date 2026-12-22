use std::process::Command;

use sonarri18n::cli::{parse_cli, CliCommand};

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
    for args in [vec![], vec!["run".to_string()]] {
        let output = Command::new(env!("CARGO_BIN_EXE_sonarri18n"))
            .args(&args)
            .output()
            .expect("run sonarri18n");

        assert!(output.status.success());
        assert!(output.stdout.is_empty(), "run must not print the version");
    }
}

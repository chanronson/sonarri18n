use std::process::ExitCode;

use sonarri18n::cli::{parse_cli, CliCommand};

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse_cli(&args) {
        Ok(command) => command,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(3);
        }
    };

    match command {
        CliCommand::Version => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliCommand::Run => ExitCode::SUCCESS,
        CliCommand::Check { .. } => {
            eprintln!("check is not implemented yet");
            ExitCode::from(3)
        }
        CliCommand::Healthcheck => {
            eprintln!("healthcheck is not implemented yet");
            ExitCode::from(3)
        }
    }
}

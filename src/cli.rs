//! Command-line parsing for the `sonarri18n` binary.

use clap::{Parser, Subcommand};

/// Parsed CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    /// Default action: start the server, poller, and engine.
    Run,
    /// Print the crate version.
    Version,
    /// Probe one local file and print a JSON verdict.
    Check {
        path: String,
        expected: Vec<String>,
        mode: Option<String>,
    },
    /// Probe the local HTTP health endpoint.
    Healthcheck,
}

/// CLI parsing error.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("{0}")]
    Usage(String),
}

#[derive(Debug, Parser)]
#[command(
    name = "sonarri18n",
    about = "Verify downloaded Sonarr/Radarr media languages",
    disable_version_flag = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the server, poller, and engine.
    Run,
    /// Print the crate version.
    Version,
    /// Probe one file and print its verdict as JSON.
    Check {
        /// Path to the media file (flag form).
        #[arg(
            long = "path",
            value_name = "FILE",
            conflicts_with = "positional_path",
            required_unless_present = "positional_path"
        )]
        path: Option<String>,
        /// Path to the media file (positional form).
        #[arg(value_name = "FILE")]
        positional_path: Option<String>,
        /// Comma-separated expected language codes.
        #[arg(long = "expected", value_name = "LANGS")]
        expected: String,
        /// Check mode: audio, subtitles, any, or all.
        #[arg(long = "mode", value_name = "MODE")]
        mode: Option<String>,
    },
    /// Probe the local HTTP health endpoint.
    Healthcheck,
}

/// Parse CLI arguments (without the program name) into a [`CliCommand`].
pub fn parse_cli(args: &[String]) -> Result<CliCommand, CliError> {
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push("sonarri18n".to_string());
    full_args.extend_from_slice(args);

    let cli = Cli::try_parse_from(full_args).map_err(|err| CliError::Usage(err.to_string()))?;

    match cli.command {
        None => Ok(CliCommand::Run),
        Some(Commands::Run) => Ok(CliCommand::Run),
        Some(Commands::Version) => Ok(CliCommand::Version),
        Some(Commands::Check {
            path,
            positional_path,
            expected,
            mode,
        }) => {
            let path = path
                .or(positional_path)
                .ok_or_else(|| CliError::Usage("check requires --path <FILE>".to_string()))?;
            let expected: Vec<String> = expected
                .split(',')
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect();
            if expected.is_empty() {
                return Err(CliError::Usage(
                    "check requires --expected <LANGS>".to_string(),
                ));
            }
            Ok(CliCommand::Check {
                path,
                expected,
                mode,
            })
        }
        Some(Commands::Healthcheck) => Ok(CliCommand::Healthcheck),
    }
}

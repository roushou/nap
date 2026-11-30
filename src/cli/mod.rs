//! The `nap` command line: the arguments it accepts, and running the
//! subcommand they name.
//!
//! Everything below this module (the subcommands in [`commands`] and what
//! they print in [`output`]) is private to it. From outside, the command line
//! is [`Cli::parse`] and [`Cli::run`].

mod commands;
mod output;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::env::Env;
use crate::files::Files;

/// Personal automation driven by rules in a TOML file.
#[derive(Debug, Parser)]
#[command(name = "nap", version, about)]
pub struct Cli {
    /// Config file to use instead of `$XDG_CONFIG_HOME/nap/nap.toml`
    /// (or `~/.config/nap/nap.toml`).
    #[arg(long, global = true, env = "NAP_CONFIG", value_name = "PATH")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

impl Cli {
    /// Parses the process arguments. Prints usage and exits on `--help`,
    /// `--version` or arguments that do not parse.
    pub fn parse() -> Self {
        <Self as Parser>::parse()
    }

    /// Runs the subcommand and returns the process's exit code. `env` is
    /// what Nap reads from the process environment, gathered by the caller.
    pub fn run(self, env: &Env) -> ExitCode {
        let files = Files::new(env, self.config);
        let result = match self.command {
            Command::Check { json } => commands::check::execute(&files, env, json),
            Command::Run {
                rule,
                dry_run,
                json,
            } => commands::run::execute(&files, env, &rule, dry_run, json),
            Command::Daemon { log_file } => commands::daemon::execute(&files, env, log_file),
            Command::History { rule, json } => {
                commands::history::execute(&files, rule.as_deref(), json)
            }
            Command::Service { action } => commands::service::execute(&action, &files, env),
            Command::Next { rule, json } => {
                commands::next::execute(&files, env, rule.as_deref(), json)
            }
            Command::Pending { json } => commands::pending::execute(&files, json),
            Command::Confirm { rule } => commands::confirm::execute(&files, &rule),
            Command::Skip { rule } => commands::skip::execute(&files, &rule),
            Command::Schema => commands::schema::execute(),
        };
        result.unwrap_or_else(|error| {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        })
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Validate the config and exit non-zero if anything is wrong.
    ///
    /// Checks the config against the schema, that rule names are unique, that
    /// the paths it mentions exist, and that every command can be found.
    Check {
        /// Print the result as JSON on standard output.
        #[arg(long)]
        json: bool,
    },
    /// Run one rule now, whatever its trigger.
    ///
    /// The command's output is passed through. Exits non-zero if the rule's
    /// action fails, times out or is interrupted.
    Run {
        /// Name of the rule to run.
        rule: String,
        /// Show what would happen without running, notifying or recording
        /// anything.
        #[arg(long)]
        dry_run: bool,
        /// Print the dry run as JSON on standard output. Needs `--dry-run`.
        #[arg(long, requires = "dry_run")]
        json: bool,
    },
    /// Run the scheduler: stay running and start rules when they are due.
    ///
    /// Runs in the foreground until stopped. `nap service install` sets it
    /// up to start at login instead.
    Daemon {
        /// Write the scheduler's log and the output of the commands it runs
        /// to this file instead of to the terminal.
        #[arg(long, value_name = "PATH")]
        log_file: Option<PathBuf>,
    },
    /// Have the system keep the scheduler running: start `nap daemon` at
    /// login and restart it if it crashes.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Show past runs: when, why, how long they took and how they ended.
    History {
        /// Only show runs of this rule.
        rule: Option<String>,
        /// Print the runs as JSON Lines, one record per line, as the history
        /// file stores them.
        #[arg(long)]
        json: bool,
    },
    /// Show when each rule last ran and when it is next due.
    ///
    /// Times are what a running scheduler would go by; `nap service status`
    /// says whether one is running.
    Next {
        /// Only show this rule.
        rule: Option<String>,
        /// Print the result as JSON on standard output.
        #[arg(long)]
        json: bool,
    },
    /// Show the rules waiting for an answer before they run.
    ///
    /// A rule whose action has `confirm` asks each time the scheduler starts
    /// it, and runs only after `nap confirm`.
    Pending {
        /// Print the requests as JSON on standard output.
        #[arg(long)]
        json: bool,
    },
    /// Let a rule that is waiting for an answer run.
    Confirm {
        /// Name of the waiting rule.
        rule: String,
    },
    /// Stop a rule that is waiting for an answer from running this time.
    Skip {
        /// Name of the waiting rule.
        rule: String,
    },
    /// Print the JSON Schema of the config, for editor support.
    Schema,
}

#[derive(Debug, Subcommand)]
enum ServiceAction {
    /// Install the service and start the scheduler now.
    ///
    /// Records the `PATH` of the shell this is run from, because the system
    /// starts services with a bare one. Run it again after changing `PATH`
    /// or moving the `nap` executable.
    Install,
    /// Stop the scheduler and remove the service.
    Uninstall,
    /// Show whether the service is installed and the scheduler running.
    /// Exits non-zero if it is not running.
    Status,
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn arguments_are_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn config_can_be_given_before_or_after_the_command() {
        for args in [
            ["nap", "--config", "a.toml", "check"],
            ["nap", "check", "--config", "a.toml"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(cli.config, Some(PathBuf::from("a.toml")));
            assert!(matches!(cli.command, Command::Check { json: false }));
        }
    }
}

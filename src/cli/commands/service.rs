//! `nap service`: having the system keep the scheduler running.

use std::ffi::OsStr;
use std::process::ExitCode;

use anyhow::{Context, bail};

use crate::cli::ServiceAction;
use crate::env::Env;
use crate::files::Files;
use crate::platform::{Service, ServiceSpec, SystemTools};

/// Runs a `nap service` subcommand and prints its report. `status` fails
/// when the scheduler is not running.
pub fn execute(action: &ServiceAction, files: &Files, env: &Env) -> anyhow::Result<ExitCode> {
    let report = service(action, files, env)?;
    super::print(&report)?;
    let running = !matches!(action, ServiceAction::Status) || is_running(&report);
    Ok(if running {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn service(action: &ServiceAction, files: &Files, env: &Env) -> anyhow::Result<String> {
    let Some(home) = env.home() else {
        bail!("cannot manage the service: the home directory is unknown");
    };
    let config_home = env
        .config_home()
        .context("cannot locate the config directory: the home directory is unknown")?;
    let service = Service::system(home, &config_home);
    let unit = service.unit_path().display().to_string();
    let mut tools = SystemTools;

    match action {
        ServiceAction::Install => {
            let spec = spec(files, env)?;
            service.install(&spec, &mut tools)?;
            let path = match spec.environment.get("PATH") {
                Some(path) => format!("commands are looked up on PATH={path}"),
                None => "no PATH was recorded, because none is set here".to_owned(),
            };
            Ok(format!(
                "installed `{unit}`\n\
                 the scheduler is running and will start at every login\n\
                 {path}\n\
                 its log: {}\n",
                service.log_hint(&spec)
            ))
        }
        ServiceAction::Uninstall => {
            if service.uninstall(&mut tools)? {
                Ok(format!(
                    "removed `{unit}`\nthe scheduler is stopped and will no longer start at login\n"
                ))
            } else {
                Ok(format!("nothing to remove: `{unit}` does not exist\n"))
            }
        }
        ServiceAction::Status => {
            let installed = if service.is_installed() {
                "installed"
            } else {
                "not installed"
            };
            let running = if service.is_running(&mut tools)? {
                "running"
            } else {
                "not running"
            };
            let mut status =
                format!("service file: `{unit}` ({installed})\nscheduler: {running}\n");
            if let Some(recorded) = service.recorded_path() {
                status.push_str(&format!("recorded PATH: {recorded}\n"));
                let current = env.path().and_then(OsStr::to_str);
                if current.is_some_and(|current| current != recorded) {
                    status.push_str(
                        "  this differs from the PATH here; run `nap service install` again to record this one\n",
                    );
                }
            }
            Ok(status)
        }
    }
}

/// Whether the status text says the scheduler is running.
fn is_running(status: &str) -> bool {
    status.lines().any(|line| line == "scheduler: running")
}

/// What the service should run: this very executable, with the environment
/// of the shell that is installing it.
fn spec(files: &Files, env: &Env) -> anyhow::Result<ServiceSpec> {
    let program =
        std::env::current_exe().context("cannot find the path of the `nap` executable")?;
    // The scheduler starts in another directory, so a relative `--config`
    // has to be pinned down now.
    let config = files
        .config_override()
        .map(|path| {
            std::path::absolute(path)
                .with_context(|| format!("cannot resolve `{}`", path.display()))
        })
        .transpose()?;

    Ok(ServiceSpec {
        program,
        config,
        log_file: files.daemon_log()?,
        environment: env.for_service(),
    })
}

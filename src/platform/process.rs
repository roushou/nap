//! Running commands as child processes.

use std::fs::File;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

use super::interrupt::Interrupt;
use crate::engine::{CommandSpec, EffectError, ExecOutcome, ProcessRunner};

/// How often a running command is checked on.
const POLL: Duration = Duration::from_millis(20);

/// Runs commands as child processes, the same way on macOS and Linux.
///
/// Each command gets its own process group, so that stopping it (on timeout,
/// or when Nap is interrupted) also stops whatever it started. Stopping means
/// `SIGTERM` to the group, then `SIGKILL` to whatever is left once the grace
/// period is over.
///
/// The command's output goes wherever Nap's own output goes, unless
/// [`UnixProcessRunner::with_output`] sends it to a file. Its input is
/// closed: rules run unattended.
#[derive(Debug, Clone)]
pub struct UnixProcessRunner {
    interrupt: Interrupt,
    grace: Duration,
    output: Option<Arc<File>>,
}

impl UnixProcessRunner {
    /// How long a command gets to exit after `SIGTERM` before `SIGKILL`.
    pub const GRACE: Duration = Duration::from_secs(5);

    /// A runner that stops its command when `interrupt` is raised.
    pub fn new(interrupt: Interrupt) -> Self {
        Self {
            interrupt,
            grace: Self::GRACE,
            output: None,
        }
    }

    /// Changes the grace period between `SIGTERM` and `SIGKILL`.
    #[cfg(test)]
    #[must_use]
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Sends the output of every command to `file` instead of to Nap's own
    /// output.
    #[must_use]
    pub fn with_output(mut self, file: Arc<File>) -> Self {
        self.output = Some(file);
        self
    }

    /// Stops the command's whole process group and reaps the command.
    fn stop(&self, child: &mut Child, group: Pid) -> io::Result<()> {
        signal_group(group, Signal::TERM);
        let give_up = Instant::now() + self.grace;
        let mut reaped = false;
        loop {
            if !reaped {
                reaped = child.try_wait()?.is_some();
            }
            if reaped && !group_is_alive(group) {
                return Ok(());
            }
            if Instant::now() >= give_up {
                break;
            }
            thread::sleep(POLL);
        }
        signal_group(group, Signal::KILL);
        if !reaped {
            child.wait()?;
        }
        Ok(())
    }
}

impl ProcessRunner for UnixProcessRunner {
    fn run(&mut self, command: &CommandSpec) -> Result<ExecOutcome, EffectError> {
        let program = || command.program.to_string_lossy().into_owned();

        let mut process = Command::new(&command.program);
        process
            .args(&command.args)
            .envs(&command.env)
            .stdin(Stdio::null())
            .process_group(0);
        if let Some(cwd) = &command.cwd {
            process.current_dir(cwd);
        }
        if let Some(output) = &self.output {
            let spawn_error = |source| EffectError::Spawn {
                program: program(),
                source,
            };
            process.stdout(output.try_clone().map_err(spawn_error)?);
            process.stderr(output.try_clone().map_err(spawn_error)?);
        }
        let mut child = process.spawn().map_err(|source| EffectError::Spawn {
            program: program(),
            source,
        })?;

        // The child leads a new process group whose id is its own pid.
        let group = Pid::from_child(&child);
        let deadline = command
            .timeout
            .and_then(|timeout| Instant::now().checked_add(timeout));

        let outcome = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(outcome(status)),
                Ok(None) => {}
                Err(source) => {
                    // Nap can no longer tell what the command is doing, so it
                    // must not be left running unsupervised.
                    signal_group(group, Signal::KILL);
                    break Err(source);
                }
            }
            if self.interrupt.is_raised() {
                break self
                    .stop(&mut child, group)
                    .map(|()| ExecOutcome::Interrupted);
            }
            let now = Instant::now();
            match deadline {
                Some(deadline) if now >= deadline => {
                    break self.stop(&mut child, group).map(|()| ExecOutcome::TimedOut);
                }
                Some(deadline) => thread::sleep(POLL.min(deadline - now)),
                None => thread::sleep(POLL),
            }
        };
        outcome.map_err(|source| EffectError::Wait {
            program: program(),
            source,
        })
    }
}

fn outcome(status: ExitStatus) -> ExecOutcome {
    match (status.code(), status.signal()) {
        (Some(code), _) => ExecOutcome::Exited { code },
        (None, Some(signal)) => ExecOutcome::Signaled { signal },
        // A process that has finished either exited or was killed by a
        // signal; report anything else as a plain failure.
        (None, None) => ExecOutcome::Exited { code: 1 },
    }
}

/// Signals every process in `group`. Fails only if the group is already
/// gone, which is exactly what the caller wants, so the result is ignored.
fn signal_group(group: Pid, signal: Signal) {
    let _ = kill_process_group(group, signal);
}

/// Whether any process in `group` could still be signalled. A group that has
/// only unreaped zombies left (which macOS reports as an error) counts as
/// gone.
fn group_is_alive(group: Pid) -> bool {
    test_kill_process_group(group).is_ok()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use rustix::process::test_kill_process;
    use tempfile::TempDir;

    use super::*;

    // These tests start real processes, all harmless: `true`, `false`,
    // `sleep`, and `sh` running a one-line script written right here.

    fn command(program: &str, args: &[&str]) -> CommandSpec {
        CommandSpec {
            program: program.into(),
            args: args.iter().map(Into::into).collect(),
            cwd: None,
            env: BTreeMap::new(),
            timeout: None,
        }
    }

    fn sh(script: &str) -> CommandSpec {
        command("sh", &["-c", script])
    }

    fn runner() -> UnixProcessRunner {
        UnixProcessRunner::new(Interrupt::new()).with_grace(Duration::from_millis(300))
    }

    fn run(command: &CommandSpec) -> ExecOutcome {
        runner().run(command).unwrap()
    }

    /// Waits for `condition`, for when the operating system needs a moment.
    fn eventually(mut condition: impl FnMut() -> bool) -> bool {
        let give_up = Instant::now() + Duration::from_secs(5);
        while Instant::now() < give_up {
            if condition() {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn reports_exit_codes() {
        assert_eq!(run(&command("true", &[])), ExecOutcome::Exited { code: 0 });
        assert_eq!(run(&command("false", &[])), ExecOutcome::Exited { code: 1 });
        assert_eq!(run(&sh("exit 42")), ExecOutcome::Exited { code: 42 });
    }

    #[test]
    fn reports_a_command_killed_by_a_signal() {
        assert_eq!(
            run(&sh("kill -KILL $$")),
            ExecOutcome::Signaled { signal: 9 }
        );
    }

    #[test]
    fn a_program_that_does_not_exist_cannot_start() {
        let error = runner()
            .run(&command("nap-test-no-such-program", &[]))
            .unwrap_err();
        assert_eq!(error.to_string(), "cannot start `nap-test-no-such-program`");
        assert!(matches!(error, EffectError::Spawn { .. }));
    }

    #[test]
    fn passes_arguments_environment_and_working_directory() {
        let directory = TempDir::new().unwrap();
        fs::write(directory.path().join("marker"), "").unwrap();

        let mut spec =
            sh(r#"test "$1" = "an argument" && test "$NAP_TEST" = "from env" && test -f marker"#);
        spec.args.extend(["sh".into(), "an argument".into()]);
        spec.env.insert("NAP_TEST".into(), "from env".into());
        spec.cwd = Some(directory.path().to_owned());
        assert_eq!(run(&spec), ExecOutcome::Exited { code: 0 });

        spec.cwd = None;
        assert_eq!(run(&spec), ExecOutcome::Exited { code: 1 });
    }

    #[test]
    fn output_can_be_sent_to_a_file() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("output.log");
        let file = Arc::new(
            File::options()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap(),
        );
        let mut runner = runner().with_output(file);

        let both = sh("echo to stdout; echo to stderr >&2");
        assert_eq!(runner.run(&both).unwrap(), ExecOutcome::Exited { code: 0 });
        assert_eq!(
            runner.run(&command("echo", &["again"])).unwrap(),
            ExecOutcome::Exited { code: 0 }
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "to stdout\nto stderr\nagain\n"
        );
    }

    #[test]
    fn the_command_cannot_read_from_the_terminal() {
        // `read` hits end-of-input at once instead of waiting for someone.
        assert_eq!(run(&sh("read line")), ExecOutcome::Exited { code: 1 });
    }

    #[test]
    fn a_command_that_finishes_in_time_is_not_timed_out() {
        let mut spec = command("true", &[]);
        spec.timeout = Some(Duration::from_secs(30));
        assert_eq!(run(&spec), ExecOutcome::Exited { code: 0 });
    }

    #[test]
    fn stops_a_command_that_runs_past_its_timeout() {
        let mut spec = command("sleep", &["30"]);
        spec.timeout = Some(Duration::from_millis(200));
        let started = Instant::now();
        assert_eq!(run(&spec), ExecOutcome::TimedOut);
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(200),
            "stopped early, after {elapsed:?}"
        );
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?} to stop");
    }

    #[test]
    fn stopping_a_command_stops_everything_it_started() {
        let directory = TempDir::new().unwrap();
        let pid_file = directory.path().join("pid");

        // The shell starts a `sleep` in the background and tells us its pid.
        let mut spec = sh(r#"sleep 30 & echo $! > "$1"; wait"#);
        spec.args
            .extend(["sh".into(), pid_file.clone().into_os_string()]);
        spec.timeout = Some(Duration::from_millis(500));
        assert_eq!(run(&spec), ExecOutcome::TimedOut);

        let pid: i32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let grandchild = Pid::from_raw(pid).unwrap();
        assert!(
            eventually(|| test_kill_process(grandchild).is_err()),
            "the background `sleep` (pid {pid}) outlived its parent"
        );
    }

    #[test]
    fn kills_a_command_that_ignores_the_request_to_stop() {
        // Ignoring SIGTERM is inherited by the `sleep` too, so only SIGKILL
        // ends this.
        let mut spec = sh(r#"trap "" TERM; sleep 30"#);
        spec.timeout = Some(Duration::from_millis(200));
        let started = Instant::now();
        assert_eq!(run(&spec), ExecOutcome::TimedOut);
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(500),
            "killed before the grace period: {elapsed:?}"
        );
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?} to kill");
    }

    #[test]
    fn stops_the_command_when_interrupted() {
        let interrupt = Interrupt::new();
        let mut runner = UnixProcessRunner::new(interrupt.clone());
        let raiser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            interrupt.raise();
        });

        let started = Instant::now();
        let outcome = runner.run(&command("sleep", &["30"])).unwrap();
        raiser.join().unwrap();
        assert_eq!(outcome, ExecOutcome::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

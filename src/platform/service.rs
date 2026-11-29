//! Having the operating system keep `nap daemon` running.
//!
//! One unit, not one per rule: a launchd agent on macOS, a systemd user
//! service elsewhere. It starts the scheduler at login and restarts it if it
//! crashes; everything about rules stays inside the scheduler.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What the service runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    /// The `nap` executable, as an absolute path.
    pub program: PathBuf,
    /// The config file to pass with `--config`, if not the default one.
    pub config: Option<PathBuf>,
    /// Where the scheduler writes its log on systems without a journal.
    pub log_file: PathBuf,
    /// Variables to set for the scheduler. The service manager starts it
    /// with a bare environment, so `PATH` in particular has to be given.
    pub environment: BTreeMap<String, String>,
}

/// A service manager that can keep the scheduler running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    kind: Kind,
    unit_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// A launchd agent in the user's GUI domain.
    Launchd { uid: u32 },
    /// A systemd user service.
    Systemd,
}

/// The service could not be managed.
#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    /// The unit file could not be written or removed.
    #[error("cannot write `{}`", path.display())]
    Unit {
        /// The unit file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
    /// The service manager's own tool could not be run.
    #[error("cannot run `{tool}`")]
    ToolUnavailable {
        /// The tool that was run.
        tool: &'static str,
        /// Why it could not be run.
        #[source]
        source: io::Error,
    },
    /// The service manager's tool ran and refused.
    #[error("`{command}` failed: {detail}")]
    ToolFailed {
        /// The command line that failed.
        command: String,
        /// What it said, or how it exited.
        detail: String,
    },
}

/// Runs the service manager's command-line tool. A trait so tests can stand
/// in for `launchctl` and `systemctl`.
pub trait Tools {
    /// Runs `tool` with `arguments` and reports how it went.
    fn run(&mut self, tool: &'static str, arguments: &[&str]) -> io::Result<ToolOutput>;

    /// Waits a moment before trying again.
    fn pause(&mut self);
}

/// How a run of a service manager's tool went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolOutput {
    /// Whether it exited with status zero.
    pub success: bool,
    /// What it printed.
    pub stdout: String,
    /// What it complained about, or how it exited.
    pub detail: String,
}

/// The real tools, looked up on `PATH`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemTools;

impl Tools for SystemTools {
    fn run(&mut self, tool: &'static str, arguments: &[&str]) -> io::Result<ToolOutput> {
        let output = Command::new(tool)
            .args(arguments)
            .stdin(Stdio::null())
            .output()?;
        let said = String::from_utf8_lossy(&output.stderr);
        let detail = match said.trim() {
            "" => output.status.to_string(),
            said => said.to_owned(),
        };
        Ok(ToolOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            detail,
        })
    }

    fn pause(&mut self) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

const LAUNCHD_LABEL: &str = "nap.daemon";
const SYSTEMD_UNIT: &str = "nap.service";

impl Service {
    /// The service manager of the system Nap was built for. `config_home`
    /// is `$XDG_CONFIG_HOME` or its default, where systemd looks for user
    /// units.
    pub fn system(home: &Path, config_home: &Path) -> Self {
        if cfg!(target_os = "macos") {
            Self::launchd(home, rustix::process::getuid().as_raw())
        } else {
            Self::systemd(config_home)
        }
    }

    /// A launchd agent for the user with id `uid`, whose home is `home`.
    pub fn launchd(home: &Path, uid: u32) -> Self {
        let unit_path = home
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        Self {
            kind: Kind::Launchd { uid },
            unit_path,
        }
    }

    /// A systemd user service, kept under `config_home`.
    pub fn systemd(config_home: &Path) -> Self {
        Self {
            kind: Kind::Systemd,
            unit_path: config_home.join("systemd/user").join(SYSTEMD_UNIT),
        }
    }

    /// The file that describes the service to the service manager.
    pub fn unit_path(&self) -> &Path {
        &self.unit_path
    }

    /// Whether the unit file exists.
    pub fn is_installed(&self) -> bool {
        self.unit_path.is_file()
    }

    /// Where to read what the scheduler logs.
    pub fn log_hint(&self, spec: &ServiceSpec) -> String {
        match self.kind {
            Kind::Launchd { .. } => spec.log_file.display().to_string(),
            Kind::Systemd => format!("journalctl --user -u {SYSTEMD_UNIT}"),
        }
    }

    /// The text of the unit file for `spec`.
    pub fn unit(&self, spec: &ServiceSpec) -> String {
        let mut arguments: Vec<OsString> = Vec::new();
        if let Some(config) = &spec.config {
            arguments.extend(["--config".into(), config.clone().into_os_string()]);
        }
        arguments.push("daemon".into());
        match self.kind {
            Kind::Launchd { .. } => {
                // launchd has no journal, so the scheduler keeps its own log.
                arguments.extend(["--log-file".into(), spec.log_file.clone().into_os_string()]);
                launchd_plist(&spec.program, &arguments, &spec.environment)
            }
            Kind::Systemd => systemd_unit(&spec.program, &arguments, &spec.environment),
        }
    }

    /// Writes the unit file and (re)starts the service, now and at every
    /// login.
    pub fn install(&self, spec: &ServiceSpec, tools: &mut dyn Tools) -> Result<(), ServiceError> {
        let unit_error = |source| ServiceError::Unit {
            path: self.unit_path.clone(),
            source,
        };
        if let Some(directory) = self.unit_path.parent() {
            fs::create_dir_all(directory).map_err(unit_error)?;
        }
        fs::write(&self.unit_path, self.unit(spec)).map_err(unit_error)?;

        let unit_path = self.unit_path.display().to_string();
        match self.kind {
            Kind::Launchd { uid } => {
                let domain = format!("gui/{uid}");
                let target = format!("{domain}/{LAUNCHD_LABEL}");
                // Replace a service that is already loaded. Unloading takes
                // launchd a moment, during which loading again is refused,
                // so try a few times.
                let was_loaded = run(tools, "launchctl", &["print", &target])?.success;
                if was_loaded {
                    run(tools, "launchctl", &["bootout", &target])?;
                }
                let mut attempts_left = if was_loaded { 10 } else { 1 };
                loop {
                    attempts_left -= 1;
                    match expect(tools, "launchctl", &["bootstrap", &domain, &unit_path]) {
                        Ok(()) => return Ok(()),
                        Err(error) if attempts_left == 0 => return Err(error),
                        Err(_) => tools.pause(),
                    }
                }
            }
            Kind::Systemd => {
                expect(tools, "systemctl", &["--user", "daemon-reload"])?;
                expect(tools, "systemctl", &["--user", "enable", SYSTEMD_UNIT])?;
                expect(tools, "systemctl", &["--user", "restart", SYSTEMD_UNIT])
            }
        }
    }

    /// Stops the service and removes the unit file. Returns whether there
    /// was anything to remove.
    pub fn uninstall(&self, tools: &mut dyn Tools) -> Result<bool, ServiceError> {
        let was_installed = self.is_installed();
        // Stopping fails if the service is not loaded, which is the goal
        // anyway, so the result is not checked.
        match self.kind {
            Kind::Launchd { uid } => {
                run(
                    tools,
                    "launchctl",
                    &["bootout", &format!("gui/{uid}/{LAUNCHD_LABEL}")],
                )?;
            }
            Kind::Systemd => {
                run(
                    tools,
                    "systemctl",
                    &["--user", "disable", "--now", SYSTEMD_UNIT],
                )?;
            }
        }
        match fs::remove_file(&self.unit_path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ServiceError::Unit {
                    path: self.unit_path.clone(),
                    source,
                });
            }
        }
        if self.kind == Kind::Systemd {
            run(tools, "systemctl", &["--user", "daemon-reload"])?;
        }
        Ok(was_installed)
    }

    /// Whether the service manager says the scheduler is running.
    pub fn is_running(&self, tools: &mut dyn Tools) -> Result<bool, ServiceError> {
        match self.kind {
            Kind::Launchd { uid } => {
                let output = run(
                    tools,
                    "launchctl",
                    &["print", &format!("gui/{uid}/{LAUNCHD_LABEL}")],
                )?;
                Ok(output.success
                    && output
                        .stdout
                        .lines()
                        .any(|line| line.trim() == "state = running"))
            }
            Kind::Systemd => Ok(run(
                tools,
                "systemctl",
                &["--user", "is-active", "--quiet", SYSTEMD_UNIT],
            )?
            .success),
        }
    }

    /// The `PATH` recorded in the installed unit file, if it is installed
    /// and records one.
    pub fn recorded_path(&self) -> Option<String> {
        let unit = fs::read_to_string(&self.unit_path).ok()?;
        match self.kind {
            Kind::Launchd { .. } => {
                let after_key = unit.split_once("<key>PATH</key>")?.1;
                let value = after_key
                    .split_once("<string>")?
                    .1
                    .split_once("</string>")?
                    .0;
                Some(xml_unescape(value))
            }
            Kind::Systemd => {
                let line = unit
                    .lines()
                    .find_map(|line| line.strip_prefix("Environment=\"PATH="))?;
                Some(systemd_unescape(line.strip_suffix('"')?))
            }
        }
    }
}

fn run(
    tools: &mut dyn Tools,
    tool: &'static str,
    arguments: &[&str],
) -> Result<ToolOutput, ServiceError> {
    tools
        .run(tool, arguments)
        .map_err(|source| ServiceError::ToolUnavailable { tool, source })
}

fn expect(
    tools: &mut dyn Tools,
    tool: &'static str,
    arguments: &[&str],
) -> Result<(), ServiceError> {
    let output = run(tools, tool, arguments)?;
    if output.success {
        return Ok(());
    }
    let command = std::iter::once(tool)
        .chain(arguments.iter().copied())
        .collect::<Vec<_>>()
        .join(" ");
    Err(ServiceError::ToolFailed {
        command,
        detail: output.detail,
    })
}

fn launchd_plist(
    program: &Path,
    arguments: &[OsString],
    environment: &BTreeMap<String, String>,
) -> String {
    let string = |text: &str| format!("<string>{}</string>", xml_escape(text));
    let mut plist = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
        "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
        "<!-- Written by `nap service install`. The next install overwrites any changes. -->\n",
        "<plist version=\"1.0\">\n",
        "<dict>\n",
    ));
    plist.push_str(&format!(
        "  <key>Label</key>\n  {}\n",
        string(LAUNCHD_LABEL)
    ));

    plist.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    plist.push_str(&format!("    {}\n", string(&program.to_string_lossy())));
    for argument in arguments {
        plist.push_str(&format!("    {}\n", string(&argument.to_string_lossy())));
    }
    plist.push_str("  </array>\n");

    if !environment.is_empty() {
        plist.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        for (name, value) in environment {
            plist.push_str(&format!(
                "    <key>{}</key>\n    {}\n",
                xml_escape(name),
                string(value)
            ));
        }
        plist.push_str("  </dict>\n");
    }

    // Start at login, and again if it ever exits with a failure. A clean
    // exit (what `SIGTERM` leads to) is left alone.
    plist.push_str(concat!(
        "  <key>RunAtLoad</key>\n  <true/>\n",
        "  <key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>\n",
        "</dict>\n",
        "</plist>\n",
    ));
    plist
}

fn systemd_unit(
    program: &Path,
    arguments: &[OsString],
    environment: &BTreeMap<String, String>,
) -> String {
    let command: Vec<String> = std::iter::once(program.as_os_str())
        .chain(arguments.iter().map(OsString::as_os_str))
        .map(|word| systemd_quote(&word.to_string_lossy(), true))
        .collect();

    let mut unit = String::from(concat!(
        "# Written by `nap service install`. The next install overwrites any changes.\n",
        "[Unit]\n",
        "Description=Nap rule scheduler\n",
        "\n",
        "[Service]\n",
    ));
    unit.push_str(&format!("ExecStart={}\n", command.join(" ")));
    for (name, value) in environment {
        unit.push_str(&format!(
            "Environment={}\n",
            systemd_quote(&format!("{name}={value}"), false)
        ));
    }
    // Restart after a crash but not after a clean stop. On stop, signal only
    // the scheduler, which stops its commands itself and records them;
    // systemd kills whatever is left after the timeout.
    unit.push_str(concat!(
        "Restart=on-failure\n",
        "RestartSec=10\n",
        "KillMode=mixed\n",
        "TimeoutStopSec=15\n",
        "\n",
        "[Install]\n",
        "WantedBy=default.target\n",
    ));
    unit
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Quotes one word for a systemd unit file. `%` always introduces a
/// specifier there, and in a command line `$` introduces a variable.
fn systemd_quote(text: &str, in_command: bool) -> String {
    let mut quoted = String::from("\"");
    for character in text.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '%' => quoted.push_str("%%"),
            '$' if in_command => quoted.push_str("$$"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// Undoes [`systemd_quote`] for the inside of an `Environment=` value.
fn systemd_unescape(text: &str) -> String {
    let mut plain = String::new();
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.next() {
                Some('n') => plain.push('\n'),
                Some(escaped) => plain.push(escaped),
                None => {}
            },
            '%' => {
                // Written doubled; skip the second one.
                characters.next();
                plain.push('%');
            }
            other => plain.push(other),
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    /// Stands in for `launchctl` and `systemctl`: remembers every call and
    /// answers as scripted. Nothing is ever really loaded.
    #[derive(Default)]
    struct FakeTools {
        calls: Vec<String>,
        /// Calls that start with one of these fail; the number says how many
        /// times before they start succeeding.
        failing: Vec<(&'static str, usize)>,
        stdout: &'static str,
        pauses: usize,
    }

    impl Tools for FakeTools {
        fn run(&mut self, tool: &'static str, arguments: &[&str]) -> io::Result<ToolOutput> {
            let call = format!("{tool} {}", arguments.join(" "));
            let fails = self
                .failing
                .iter_mut()
                .find(|(prefix, left)| call.starts_with(prefix) && *left > 0);
            let success = match fails {
                Some((_, left)) => {
                    *left -= 1;
                    false
                }
                None => true,
            };
            self.calls.push(call);
            Ok(ToolOutput {
                success,
                stdout: self.stdout.to_owned(),
                detail: "it said no".to_owned(),
            })
        }

        fn pause(&mut self) {
            self.pauses += 1;
        }
    }

    fn spec() -> ServiceSpec {
        ServiceSpec {
            program: PathBuf::from("/home/nap/.cargo/bin/nap"),
            config: None,
            log_file: PathBuf::from("/home/nap/.local/state/nap/daemon.log"),
            environment: BTreeMap::from([(
                "PATH".to_owned(),
                "/home/nap/.cargo/bin:/usr/local/bin:/usr/bin:/bin".to_owned(),
            )]),
        }
    }

    /// A spec full of characters that each unit format treats specially.
    fn awkward_spec() -> ServiceSpec {
        ServiceSpec {
            program: PathBuf::from("/home/n&p/my <tools>/nap"),
            config: Some(PathBuf::from("/home/n&p/50% \"done\"/$HOME/nap.toml")),
            log_file: PathBuf::from("/home/n&p/state/daemon.log"),
            environment: BTreeMap::from([
                (
                    "PATH".to_owned(),
                    "/opt/a&b/bin:/weird%path:/with \"quotes\"\\and$dollar".to_owned(),
                ),
                ("XDG_STATE_HOME".to_owned(), "/home/n&p/state".to_owned()),
            ]),
        }
    }

    #[test]
    fn the_launchd_agent_starts_the_daemon_at_login_with_its_own_log() {
        let service = Service::launchd(Path::new("/home/nap"), 501);
        assert_eq!(
            service.unit_path(),
            Path::new("/home/nap/Library/LaunchAgents/nap.daemon.plist")
        );
        assert_eq!(
            service.log_hint(&spec()),
            "/home/nap/.local/state/nap/daemon.log"
        );
        insta::assert_snapshot!(service.unit(&spec()));
    }

    #[test]
    fn the_systemd_service_starts_the_daemon_at_login_and_logs_to_the_journal() {
        let service = Service::systemd(Path::new("/home/nap/.config"));
        assert_eq!(
            service.unit_path(),
            Path::new("/home/nap/.config/systemd/user/nap.service")
        );
        assert_eq!(
            service.log_hint(&spec()),
            "journalctl --user -u nap.service"
        );
        insta::assert_snapshot!(service.unit(&spec()));
    }

    #[test]
    fn special_characters_are_escaped_in_the_launchd_agent() {
        insta::assert_snapshot!(
            Service::launchd(Path::new("/home/nap"), 501).unit(&awkward_spec())
        );
    }

    #[test]
    fn special_characters_are_escaped_in_the_systemd_service() {
        insta::assert_snapshot!(
            Service::systemd(Path::new("/home/nap/.config")).unit(&awkward_spec())
        );
    }

    #[test]
    fn the_recorded_path_survives_escaping_in_both_formats() {
        let directory = TempDir::new().unwrap();
        let services = [
            Service::launchd(directory.path(), 501),
            Service::systemd(directory.path()),
        ];
        for service in services {
            assert_eq!(service.recorded_path(), None);
            for spec in [spec(), awkward_spec()] {
                service.install(&spec, &mut FakeTools::default()).unwrap();
                assert_eq!(
                    service.recorded_path().as_ref(),
                    spec.environment.get("PATH")
                );
            }
        }
    }

    #[test]
    fn installing_with_launchd_writes_the_agent_and_loads_it() {
        let directory = TempDir::new().unwrap();
        let service = Service::launchd(directory.path(), 501);
        let plist = service.unit_path().display().to_string();
        assert!(!service.is_installed());

        // Not loaded yet: `print` fails, so there is nothing to unload.
        let mut tools = FakeTools {
            failing: vec![("launchctl print", 1)],
            ..FakeTools::default()
        };
        service.install(&spec(), &mut tools).unwrap();
        assert!(service.is_installed());
        assert_eq!(
            fs::read_to_string(service.unit_path()).unwrap(),
            service.unit(&spec())
        );
        assert_eq!(
            tools.calls,
            [
                "launchctl print gui/501/nap.daemon".to_owned(),
                format!("launchctl bootstrap gui/501 {plist}")
            ]
        );
    }

    #[test]
    fn reinstalling_with_launchd_unloads_first_and_waits_for_launchd() {
        let directory = TempDir::new().unwrap();
        let service = Service::launchd(directory.path(), 501);
        let plist = service.unit_path().display().to_string();

        // Loaded already, and launchd refuses the first two attempts to load
        // again while it is still unloading.
        let mut tools = FakeTools {
            failing: vec![("launchctl bootstrap", 2)],
            ..FakeTools::default()
        };
        service.install(&spec(), &mut tools).unwrap();
        let bootstrap = format!("launchctl bootstrap gui/501 {plist}");
        assert_eq!(
            tools.calls,
            [
                "launchctl print gui/501/nap.daemon".to_owned(),
                "launchctl bootout gui/501/nap.daemon".to_owned(),
                bootstrap.clone(),
                bootstrap.clone(),
                bootstrap,
            ]
        );
        assert_eq!(tools.pauses, 2);
    }

    #[test]
    fn a_launchd_refusal_is_reported_with_the_command() {
        let directory = TempDir::new().unwrap();
        let service = Service::launchd(directory.path(), 501);
        let failing = vec![("launchctl print", 1), ("launchctl bootstrap", usize::MAX)];
        let mut tools = FakeTools {
            failing,
            ..FakeTools::default()
        };
        let error = service.install(&spec(), &mut tools).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "`launchctl bootstrap gui/501 {}` failed: it said no",
                service.unit_path().display()
            )
        );
    }

    #[test]
    fn installing_with_systemd_writes_the_unit_enables_and_restarts_it() {
        let directory = TempDir::new().unwrap();
        let service = Service::systemd(directory.path());
        let mut tools = FakeTools::default();
        service.install(&spec(), &mut tools).unwrap();
        assert_eq!(
            fs::read_to_string(service.unit_path()).unwrap(),
            service.unit(&spec())
        );
        assert_eq!(
            tools.calls,
            [
                "systemctl --user daemon-reload",
                "systemctl --user enable nap.service",
                "systemctl --user restart nap.service"
            ]
        );
    }

    #[test]
    fn uninstalling_stops_the_service_and_removes_the_unit() {
        let directory = TempDir::new().unwrap();

        let launchd = Service::launchd(directory.path(), 501);
        launchd.install(&spec(), &mut FakeTools::default()).unwrap();
        let mut tools = FakeTools::default();
        assert!(launchd.uninstall(&mut tools).unwrap());
        assert!(!launchd.is_installed());
        assert_eq!(tools.calls, ["launchctl bootout gui/501/nap.daemon"]);

        let systemd = Service::systemd(directory.path());
        systemd.install(&spec(), &mut FakeTools::default()).unwrap();
        let mut tools = FakeTools::default();
        assert!(systemd.uninstall(&mut tools).unwrap());
        assert!(!systemd.is_installed());
        assert_eq!(
            tools.calls,
            [
                "systemctl --user disable --now nap.service",
                "systemctl --user daemon-reload"
            ]
        );
    }

    #[test]
    fn uninstalling_what_is_not_installed_is_not_an_error() {
        let directory = TempDir::new().unwrap();
        let service = Service::launchd(directory.path(), 501);
        // launchctl complains that nothing is loaded; that is fine.
        let mut tools = FakeTools {
            failing: vec![("launchctl bootout", 1)],
            ..FakeTools::default()
        };
        assert!(!service.uninstall(&mut tools).unwrap());
    }

    #[test]
    fn launchd_reports_running_only_when_the_job_says_so() {
        let service = Service::launchd(Path::new("/home/nap"), 501);

        let mut running = FakeTools {
            stdout: "gui/501/nap.daemon = {\n\tstate = running\n}\n",
            ..FakeTools::default()
        };
        assert!(service.is_running(&mut running).unwrap());
        assert_eq!(running.calls, ["launchctl print gui/501/nap.daemon"]);

        let mut waiting = FakeTools {
            stdout: "gui/501/nap.daemon = {\n\tstate = not running\n}\n",
            ..FakeTools::default()
        };
        assert!(!service.is_running(&mut waiting).unwrap());

        let mut not_loaded = FakeTools {
            failing: vec![("launchctl print", 1)],
            ..FakeTools::default()
        };
        assert!(!service.is_running(&mut not_loaded).unwrap());
    }

    #[test]
    fn systemd_reports_running_when_the_unit_is_active() {
        let service = Service::systemd(Path::new("/home/nap/.config"));
        let mut active = FakeTools::default();
        assert!(service.is_running(&mut active).unwrap());
        assert_eq!(
            active.calls,
            ["systemctl --user is-active --quiet nap.service"]
        );

        let mut inactive = FakeTools {
            failing: vec![("systemctl", 1)],
            ..FakeTools::default()
        };
        assert!(!service.is_running(&mut inactive).unwrap());
    }
}

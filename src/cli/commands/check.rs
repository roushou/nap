//! `nap check`: load the config, then check what depends on the machine: do
//! the paths in the config exist, can every command be found, and can every
//! fact be read.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::cli::output;
use crate::engine::Facts;
use crate::env::Env;
use crate::files::Files;
use crate::manifest::{
    Action, ConfigDiagnostic, ExecAction, KeyPath, LoadedConfig, Trigger, When, expand_tilde,
};
use crate::platform::{SystemFacts, ToolNotifier};

/// Loads the config and checks it against this machine.
pub fn execute(files: &Files, env: &Env, json: bool) -> anyhow::Result<ExitCode> {
    let loaded = match super::load(files, env, json)? {
        Ok(loaded) => loaded,
        Err(code) => return Ok(code),
    };

    let notifier = ToolNotifier::system();
    let machine = Machine {
        home: env.home(),
        path: env.path(),
        notifier: notifier.program(),
    };
    let problems = check_machine(&loaded, &machine, &mut SystemFacts::system());
    if !problems.is_empty() {
        return super::fail(env, json, loaded.file(), &problems);
    }

    let count = loaded.config().rules.len();
    if json {
        super::print(&output::json::valid(loaded.file(), count))?;
        return Ok(ExitCode::SUCCESS);
    }
    let noun = if count == 1 { "rule" } else { "rules" };
    super::print(&format!("`{}` is valid: {count} {noun}\n", loaded.file()))?;
    Ok(ExitCode::SUCCESS)
}

/// What `nap check` needs to know about the machine it runs on.
#[derive(Debug, Clone, Copy)]
pub struct Machine<'a> {
    /// The user's home directory, for expanding `~`.
    pub home: Option<&'a Path>,
    /// The `PATH` that commands are looked up on.
    pub path: Option<&'a OsStr>,
    /// The tool that shows notifications: a name on `PATH`, or a path.
    pub notifier: &'a Path,
}

/// Checks a loaded config against the machine and returns what is wrong, in
/// file order. Only reads: file metadata, and the facts that conditions use.
pub fn check_machine(
    loaded: &LoadedConfig,
    machine: &Machine<'_>,
    facts: &mut dyn Facts,
) -> Vec<ConfigDiagnostic> {
    let mut checker = Checker {
        loaded,
        machine,
        facts,
        problems: Vec::new(),
    };
    for (index, rule) in loaded.config().rules.iter().enumerate() {
        let rule_path = KeyPath::rule(index);
        if let Trigger::Watch(paths) = &rule.trigger {
            let watch = rule_path.clone().key("trigger").key("watch");
            for (position, path) in paths.as_slice().iter().enumerate() {
                checker.watched_path(path.as_str(), &watch.clone().index(position));
            }
        }
        if let Some(when) = &rule.when {
            checker.when(when, &rule_path.clone().key("when"));
        }
        if let Some(for_each) = &rule.for_each {
            let at = rule_path.clone().key("for-each");
            checker.source(
                for_each.dir.under.as_str(),
                &at.clone().key("dir").key("under"),
            );
            if let Some(until) = &for_each.until {
                checker.when(until, &at.key("until"));
            }
        }
        match &rule.action {
            Action::Exec(exec) => checker.exec(exec, &rule_path.key("action")),
            Action::Notify(_) => checker.notifier(&rule_path.key("action").key("notify")),
        }
    }
    // Report in file order, whatever order the checks ran in.
    checker
        .problems
        .sort_by_key(|problem| problem.span().map(|span| span.start));
    checker.problems
}

struct Checker<'a> {
    loaded: &'a LoadedConfig,
    machine: &'a Machine<'a>,
    facts: &'a mut dyn Facts,
    problems: Vec<ConfigDiagnostic>,
}

impl Checker<'_> {
    fn watched_path(&mut self, raw: &str, at: &KeyPath) {
        let Some(path) = self.expand(raw, at) else {
            return;
        };
        if !path.exists() {
            self.report(
                at,
                format!("watched path `{raw}` does not exist"),
                raw,
                &path,
            );
        }
    }

    fn exec(&mut self, exec: &ExecAction, action: &KeyPath) {
        let cwd = exec.cwd.as_ref().and_then(|cwd| {
            let at = action.clone().key("cwd");
            let raw = cwd.as_str();
            let path = self.expand(raw, &at)?;
            if !path.is_dir() {
                let problem = if path.exists() {
                    "is not a directory"
                } else {
                    "does not exist"
                };
                self.report(
                    &at,
                    format!("working directory `{raw}` {problem}"),
                    raw,
                    &path,
                );
            }
            Some(path)
        });

        let argv = action.clone().key("exec");
        self.program(exec, cwd.as_deref(), &argv.clone().index(0));
        for (position, argument) in exec.exec.args().iter().enumerate() {
            // Arguments are not checked, only expanded: all that can go wrong
            // is a `~` with no home directory to stand for.
            self.expand(argument, &argv.clone().index(position + 1));
        }
    }

    fn program(&mut self, exec: &ExecAction, cwd: Option<&Path>, at: &KeyPath) {
        let raw = exec.exec.program();
        let Some(program) = self.expand(raw, at) else {
            return;
        };

        // Like `execvp`: a program without a slash is looked up on `PATH`,
        // anything else is a path to the executable.
        if !raw.contains('/') && raw != "~" {
            let rule_path = exec.env.iter().find(|(name, _)| name.as_str() == "PATH");
            let search = match rule_path {
                Some((_, value)) => Some(OsStr::new(value.as_str())),
                None => self.machine.path,
            };
            if !on_path(raw, search) {
                let problem = self
                    .loaded
                    .error_at(at, format!("program `{raw}` was not found on `PATH`"))
                    .with_help("the first element of `exec` must be an executable on `PATH`, or the path to one");
                self.problems.push(problem);
            }
            return;
        }

        let program = match (program.is_absolute(), cwd) {
            (true, _) => program,
            (false, Some(cwd)) => cwd.join(program),
            (false, None) => {
                // A relative program is resolved from `cwd`. If `cwd` is set
                // but could not be expanded, that was already reported.
                if exec.cwd.is_none() {
                    let problem = self
                        .loaded
                        .error_at(
                            at,
                            format!(
                                "program `{raw}` is a relative path, but the action has no `cwd`"
                            ),
                        )
                        .with_help("use an absolute path, a path starting with `~/`, or set `cwd`");
                    self.problems.push(problem);
                }
                return;
            }
        };
        if !is_executable(&program) {
            let problem = if program.exists() {
                "is not an executable file"
            } else {
                "does not exist"
            };
            self.report(at, format!("program `{raw}` {problem}"), raw, &program);
        }
    }

    /// Checks that the directory a `for-each` searches is there.
    fn source(&mut self, raw: &str, at: &KeyPath) {
        let Some(path) = self.expand(raw, at) else {
            return;
        };
        if !path.is_dir() {
            let problem = if path.exists() {
                "is not a directory"
            } else {
                "does not exist"
            };
            self.report(at, format!("directory `{raw}` {problem}"), raw, &path);
        }
    }

    /// Checks that every fact a condition names can be read right now.
    /// Whether the condition holds is not `nap check`'s business.
    fn when(&mut self, when: &When, at: &KeyPath) {
        if let Some(disk_free) = &when.disk_free {
            let at = at.clone().key("disk-free");
            let volume = match &disk_free.path {
                Some(path) => {
                    let at = at.clone().key("path");
                    let raw = path.as_str();
                    self.expand(raw, &at).filter(|resolved| {
                        let exists = resolved.exists();
                        if !exists {
                            self.report(&at, format!("path `{raw}` does not exist"), raw, resolved);
                        }
                        exists
                    })
                }
                None => {
                    if self.machine.home.is_none() {
                        let problem = self
                            .loaded
                            .error_at(&at, "`disk-free` measures the home directory's volume, but the home directory is unknown")
                            .with_help("give the fact a `path`, or check that `HOME` is set");
                        self.problems.push(problem);
                    }
                    self.machine.home.map(Path::to_path_buf)
                }
            };
            if let Some(volume) = volume
                && let Err(error) = self.facts.disk_free(&volume)
            {
                self.problems
                    .push(self.loaded.error_at(&at, error.to_string()));
            }
        }
        if when.power.is_some()
            && let Err(error) = self.facts.power()
        {
            self.problems.push(
                self.loaded
                    .error_at(&at.clone().key("power"), error.to_string()),
            );
        }
        for (key, group) in [("any", &when.any), ("all", &when.all)] {
            for (position, condition) in group.iter().flatten().enumerate() {
                self.when(condition, &at.clone().key(key).index(position));
            }
        }
        if let Some(negated) = &when.not {
            self.when(negated, &at.clone().key("not"));
        }
    }

    fn notifier(&mut self, at: &KeyPath) {
        let tool = self.machine.notifier;
        let found = match tool.to_str().filter(|name| !name.contains('/')) {
            Some(name) => on_path(name, self.machine.path),
            None => is_executable(tool),
        };
        if !found {
            let tool = tool.display();
            let problem = self
                .loaded
                .error_at(
                    at,
                    format!("notifications need `{tool}`, which was not found on `PATH`"),
                )
                .with_help(format!(
                    "Nap shows notifications by running `{tool}`; install it or put it on `PATH`"
                ));
            self.problems.push(problem);
        }
    }

    /// Expands `~` in `raw`, reporting a problem at `at` if that needs a home
    /// directory and there is none.
    fn expand(&mut self, raw: &str, at: &KeyPath) -> Option<PathBuf> {
        match expand_tilde(raw, self.machine.home) {
            Ok(path) => Some(path),
            Err(error) => {
                let problem = self
                    .loaded
                    .error_at(at, error.to_string())
                    .with_help("is `HOME` set?");
                self.problems.push(problem);
                None
            }
        }
    }

    /// Records a problem with the path at `at`, showing what the path
    /// resolved to when that differs from what the config says.
    fn report(&mut self, at: &KeyPath, message: String, raw: &str, resolved: &Path) {
        let mut problem = self.loaded.error_at(at, message);
        if resolved != Path::new(raw) {
            problem = problem.with_label(format!("resolves to `{}`", resolved.display()));
        }
        self.problems.push(problem);
    }
}

fn on_path(program: &str, search: Option<&OsStr>) -> bool {
    let Some(search) = search else { return false };
    std::env::split_paths(search)
        // An empty or relative `PATH` entry means "the current directory",
        // which is not somewhere a scheduled rule should find programs.
        .filter(|dir| dir.is_absolute())
        .any(|dir| is_executable(&dir.join(program)))
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    /// A throwaway home directory with a `bin/` holding one fake program.
    /// Nothing in it is ever executed.
    struct Sandbox {
        dir: TempDir,
        path: OsString,
        power_readable: bool,
    }

    /// Facts for a machine where free space can be read for any path that
    /// exists, and the power source may or may not be readable.
    struct FakeFacts {
        power_readable: bool,
    }

    impl Facts for FakeFacts {
        fn disk_free(
            &mut self,
            path: &Path,
        ) -> Result<crate::manifest::Bytes, crate::engine::FactError> {
            if path.exists() {
                return Ok(crate::manifest::Bytes::new(1 << 30));
            }
            Err(crate::engine::FactError {
                fact: format!("`disk-free` of `{}`", path.display()),
                detail: "No such file or directory".to_owned(),
            })
        }

        fn power(&mut self) -> Result<crate::manifest::PowerSource, crate::engine::FactError> {
            if self.power_readable {
                return Ok(crate::manifest::PowerSource::Ac);
            }
            Err(crate::engine::FactError {
                fact: "`power`".to_owned(),
                detail: "cannot run `pmset`".to_owned(),
            })
        }
    }

    impl Sandbox {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            // Resolve symlinks (`/var` on macOS) so paths compare equal.
            let home = dir.path().canonicalize().unwrap();
            fs::create_dir_all(home.join("bin")).unwrap();
            fs::create_dir_all(home.join("code")).unwrap();
            let sandbox = Self {
                path: home.join("bin").into_os_string(),
                dir,
                power_readable: true,
            };
            sandbox.program("bin/tool");
            sandbox.program("bin/notify-tool");
            sandbox
        }

        fn home(&self) -> PathBuf {
            self.dir.path().canonicalize().unwrap()
        }

        fn file(&self, relative: &str) -> PathBuf {
            let path = self.home().join(relative);
            fs::write(&path, "").unwrap();
            path
        }

        fn program(&self, relative: &str) -> PathBuf {
            let path = self.file(relative);
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        }

        fn check(&self, rule_body: &str) -> Vec<(String, String)> {
            self.check_with_home(rule_body, Some(&self.home()))
        }

        /// Checks a one-rule config and returns each problem's message and
        /// the piece of config it points at.
        fn check_with_home(&self, rule_body: &str, home: Option<&Path>) -> Vec<(String, String)> {
            let text = format!("[[rule]]\nname = \"r\"\n{rule_body}\n");
            let loaded = crate::manifest::load_str("nap.toml", text.as_str()).unwrap();
            let machine = Machine {
                home,
                path: Some(&self.path),
                notifier: Path::new("notify-tool"),
            };
            let mut facts = FakeFacts {
                power_readable: self.power_readable,
            };
            check_machine(&loaded, &machine, &mut facts)
                .iter()
                .map(|problem| {
                    (
                        problem.message().to_owned(),
                        text[problem.span().unwrap()].to_owned(),
                    )
                })
                .collect()
        }
    }

    fn problem(message: &str, at: &str) -> Vec<(String, String)> {
        vec![(format!("rule `r`: {message}"), at.to_owned())]
    }

    #[test]
    fn a_config_that_matches_the_machine_has_no_problems() {
        let sandbox = Sandbox::new();
        let absolute = sandbox.home().join("code");
        let body = format!(
            r#"trigger = {{ watch = ["~/code", "{}", "~"] }}
action = {{ exec = ["tool", "-r", "~/code", "~/does-not-need-to-exist"], cwd = "~/code" }}"#,
            absolute.display()
        );
        assert_eq!(sandbox.check(&body), []);
    }

    #[test]
    fn notify_actions_and_other_triggers_need_nothing_from_the_machine() {
        let sandbox = Sandbox::new();
        assert_eq!(
            sandbox.check("trigger = \"login\"\naction = { notify = \"hi\" }"),
            []
        );
    }

    #[test]
    fn conditions_whose_facts_can_be_read_have_no_problems() {
        let sandbox = Sandbox::new();
        let body = "trigger = \"manual\"\nwhen = { disk-free = { below = \"30GiB\" }, power = \"ac\", \
                    any = [{ disk-free = { path = \"~/code\", above = \"1GiB\" } }], not = { power = \"battery\" } }\n\
                    action = { exec = [\"tool\"] }";
        assert_eq!(sandbox.check(body), []);
    }

    #[test]
    fn reports_a_disk_free_path_that_does_not_exist_wherever_it_is_nested() {
        let sandbox = Sandbox::new();
        let body = "trigger = \"manual\"\nwhen = { disk-free = { path = \"~/nope\", below = \"30GiB\" }, \
                    any = [{ power = \"ac\" }, { not = { disk-free = { path = \"/nonexistent/nap\", below = \"1GiB\" } } }] }\n\
                    action = { exec = [\"tool\"] }";
        assert_eq!(
            sandbox.check(body),
            [
                (
                    "rule `r`: path `~/nope` does not exist".to_owned(),
                    "\"~/nope\"".to_owned()
                ),
                (
                    "rule `r`: path `/nonexistent/nap` does not exist".to_owned(),
                    "\"/nonexistent/nap\"".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn reports_a_fact_that_cannot_be_read_on_this_machine() {
        let sandbox = Sandbox {
            power_readable: false,
            ..Sandbox::new()
        };
        let body =
            "trigger = \"manual\"\nwhen = { power = \"ac\" }\naction = { exec = [\"tool\"] }";
        assert_eq!(
            sandbox.check(body),
            problem("cannot read `power`: cannot run `pmset`", "\"ac\"")
        );
    }

    #[test]
    fn disk_free_without_a_path_needs_a_home_directory() {
        let sandbox = Sandbox::new();
        let body = "trigger = \"manual\"\nwhen = { disk-free = { below = \"30GiB\" } }\naction = { exec = [\"tool\"] }";
        assert_eq!(
            sandbox.check_with_home(body, None),
            problem(
                "`disk-free` measures the home directory's volume, but the home directory is unknown",
                "{ below = \"30GiB\" }"
            )
        );
    }

    #[test]
    fn for_each_needs_its_directory_and_readable_until_facts() {
        let sandbox = Sandbox::new();
        let rule = |under: &str, until: &str| {
            format!(
                "trigger = \"manual\"\nfor-each = {{ dir = {{ under = \"{under}\", containing = \"Cargo.toml\" }}{until} }}\n\
                 action = {{ exec = [\"tool\"] }}"
            )
        };
        assert_eq!(
            sandbox.check(&rule(
                "~/code",
                ", until = { disk-free = { above = \"1GiB\" } }"
            )),
            []
        );
        assert_eq!(
            sandbox.check(&rule("~/nope", "")),
            problem("directory `~/nope` does not exist", "\"~/nope\"")
        );
        sandbox.file("notes.txt");
        assert_eq!(
            sandbox.check(&rule("~/notes.txt", "")),
            problem(
                "directory `~/notes.txt` is not a directory",
                "\"~/notes.txt\""
            )
        );
        assert_eq!(
            sandbox.check(&rule(
                "~/code",
                ", until = { disk-free = { path = \"/nonexistent/nap\", above = \"1GiB\" } }"
            )),
            problem(
                "path `/nonexistent/nap` does not exist",
                "\"/nonexistent/nap\""
            )
        );
    }

    #[test]
    fn reports_a_missing_notification_tool() {
        let sandbox = Sandbox::new();
        fs::remove_file(sandbox.home().join("bin/notify-tool")).unwrap();
        let body = "trigger = \"login\"\naction = { notify = \"hi\", title = \"Nap\" }";
        assert_eq!(
            sandbox.check(body),
            problem(
                "notifications need `notify-tool`, which was not found on `PATH`",
                "\"hi\""
            )
        );
        // Rules that do not notify do not need it.
        assert_eq!(
            sandbox.check("trigger = \"login\"\naction = { exec = [\"tool\"] }"),
            []
        );
    }

    #[test]
    fn reports_missing_watched_paths() {
        let sandbox = Sandbox::new();
        let body = "trigger = { watch = [\"~/code\", \"~/nope\", \"/nonexistent/nap\"] }\naction = { notify = \"hi\" }";
        assert_eq!(
            sandbox.check(body),
            [
                (
                    "rule `r`: watched path `~/nope` does not exist".to_owned(),
                    "\"~/nope\"".to_owned()
                ),
                (
                    "rule `r`: watched path `/nonexistent/nap` does not exist".to_owned(),
                    "\"/nonexistent/nap\"".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn reports_a_missing_working_directory() {
        let sandbox = Sandbox::new();
        let body = "trigger = \"manual\"\naction = { exec = [\"tool\"], cwd = \"~/nope\" }";
        assert_eq!(
            sandbox.check(body),
            problem("working directory `~/nope` does not exist", "\"~/nope\"")
        );
    }

    #[test]
    fn reports_a_working_directory_that_is_a_file() {
        let sandbox = Sandbox::new();
        sandbox.file("notes.txt");
        let body = "trigger = \"manual\"\naction = { exec = [\"tool\"], cwd = \"~/notes.txt\" }";
        assert_eq!(
            sandbox.check(body),
            problem(
                "working directory `~/notes.txt` is not a directory",
                "\"~/notes.txt\""
            )
        );
    }

    #[test]
    fn reports_a_program_that_is_not_on_path() {
        let sandbox = Sandbox::new();
        let body = "trigger = \"manual\"\naction = { exec = [\"cargo-sweeep\", \"tool\"] }";
        assert_eq!(
            sandbox.check(body),
            problem(
                "program `cargo-sweeep` was not found on `PATH`",
                "\"cargo-sweeep\""
            )
        );
    }

    #[test]
    fn a_file_on_path_that_is_not_executable_does_not_count() {
        let sandbox = Sandbox::new();
        sandbox.file("bin/data");
        fs::create_dir(sandbox.home().join("bin/folder")).unwrap();
        for name in ["data", "folder"] {
            let body = format!("trigger = \"manual\"\naction = {{ exec = [\"{name}\"] }}");
            assert_eq!(
                sandbox.check(&body),
                problem(
                    &format!("program `{name}` was not found on `PATH`"),
                    &format!("\"{name}\"")
                )
            );
        }
    }

    #[test]
    fn a_rule_that_sets_path_is_searched_on_its_own_path() {
        let sandbox = Sandbox::new();
        fs::create_dir(sandbox.home().join("other")).unwrap();
        sandbox.program("other/special");
        let other = sandbox.home().join("other");

        let body = format!(
            "trigger = \"manual\"\naction = {{ exec = [\"special\"], env = {{ PATH = \"{}\" }} }}",
            other.display()
        );
        assert_eq!(sandbox.check(&body), []);

        let body = format!(
            "trigger = \"manual\"\naction = {{ exec = [\"tool\"], env = {{ PATH = \"{}\" }} }}",
            other.display()
        );
        assert_eq!(
            sandbox.check(&body),
            problem("program `tool` was not found on `PATH`", "\"tool\"")
        );
    }

    #[test]
    fn programs_given_as_paths_must_be_executable_files() {
        let sandbox = Sandbox::new();
        sandbox.file("code/data");

        let ok = "trigger = \"manual\"\naction = { exec = [\"~/bin/tool\"] }";
        assert_eq!(sandbox.check(ok), []);

        let missing = "trigger = \"manual\"\naction = { exec = [\"~/bin/nope\"] }";
        assert_eq!(
            sandbox.check(missing),
            problem("program `~/bin/nope` does not exist", "\"~/bin/nope\"")
        );

        let plain = "trigger = \"manual\"\naction = { exec = [\"~/code/data\"] }";
        assert_eq!(
            sandbox.check(plain),
            problem(
                "program `~/code/data` is not an executable file",
                "\"~/code/data\""
            )
        );

        let directory = "trigger = \"manual\"\naction = { exec = [\"~\"] }";
        assert_eq!(
            sandbox.check(directory),
            problem("program `~` is not an executable file", "\"~\"")
        );
    }

    #[test]
    fn relative_programs_resolve_from_the_working_directory() {
        let sandbox = Sandbox::new();
        sandbox.program("code/run.sh");

        let ok = "trigger = \"manual\"\naction = { exec = [\"./run.sh\"], cwd = \"~/code\" }";
        assert_eq!(sandbox.check(ok), []);

        let wrong_dir = "trigger = \"manual\"\naction = { exec = [\"./run.sh\"], cwd = \"~/bin\" }";
        assert_eq!(
            sandbox.check(wrong_dir),
            problem("program `./run.sh` does not exist", "\"./run.sh\"")
        );

        let no_cwd = "trigger = \"manual\"\naction = { exec = [\"./run.sh\"] }";
        assert_eq!(
            sandbox.check(no_cwd),
            problem(
                "program `./run.sh` is a relative path, but the action has no `cwd`",
                "\"./run.sh\""
            )
        );
    }

    #[test]
    fn tilde_without_a_home_directory_is_reported_wherever_it_appears() {
        let sandbox = Sandbox::new();
        let body = "trigger = { watch = [\"~/code\"] }\naction = { exec = [\"tool\", \"~/code\", \"plain\", \"~\"], cwd = \"~\" }";
        let message = "rule `r`: cannot expand `~`: the home directory is unknown".to_owned();
        assert_eq!(
            sandbox.check_with_home(body, None),
            [
                (message.clone(), "\"~/code\"".to_owned()),
                (message.clone(), "\"~/code\"".to_owned()),
                (message.clone(), "\"~\"".to_owned()),
                (message, "\"~\"".to_owned()),
            ]
        );
    }

    #[test]
    fn without_a_home_directory_absolute_paths_still_work() {
        let sandbox = Sandbox::new();
        let body = format!(
            "trigger = \"manual\"\naction = {{ exec = [\"tool\", \"/etc\"], cwd = \"{}\" }}",
            sandbox.home().display()
        );
        assert_eq!(sandbox.check_with_home(&body, None), []);
    }
}

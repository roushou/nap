//! End-to-end tests of the `nap` binary.
//!
//! Every run gets a cleared environment and a throwaway home directory, so
//! nothing here reads the real user's config, history or files. The programs
//! that rules run are harmless: `sleep`, `false`, and one-line scripts in the
//! sandbox that only write files inside it. The sandbox also holds stand-ins
//! for the notification tools, so no test ever shows a real notification.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

const VALID: &str = r#"[[rule]]
name = "tidy"
trigger = { every = "6h" }
action = { exec = ["tool", "-r", "~/code"], cwd = "~/code", timeout = "30m" }

[[rule]]
name = "hello"
trigger = "login"
action = { notify = "Welcome back" }

[[rule]]
name = "fails"
trigger = "manual"
action = { exec = ["false"] }

[[rule]]
name = "slow"
trigger = "manual"
action = { exec = ["sleep", "30"], timeout = "1s" }

[[rule]]
name = "waits"
trigger = "manual"
action = { exec = ["waiter"] }
"#;

/// Runs of `tool` leave this file behind, with the arguments it was given.
const TOOL_RAN: &str = "tool-ran";
/// The stand-in notification tools leave this file behind.
const NOTIFIED: &str = "notified";

struct Sandbox {
    home: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let sandbox = Self {
            home: TempDir::new().unwrap(),
        };
        fs::create_dir_all(sandbox.path("bin")).unwrap();
        fs::create_dir_all(sandbox.path("code")).unwrap();
        sandbox.script(
            "tool",
            &format!(r#"echo "tool ran: $*"; echo "$*" > "$HOME/{TOOL_RAN}""#),
        );
        sandbox.script("waiter", r#"touch "$HOME/waiting"; sleep 30"#);
        // Stand-ins for the service managers' tools: they note how they were
        // called and pretend, so no test ever loads a real service.
        for manager in ["launchctl", "systemctl"] {
            sandbox.script(
                manager,
                r#"echo "${0##*/} $*" >> "$HOME/service-calls"
case "$*" in
  *bootstrap* | *restart*) touch "$HOME/service-running" ;;
  *bootout* | *disable*) rm -f "$HOME/service-running" ;;
  *print* | *is-active*) [ -f "$HOME/service-running" ] || exit 1; echo "state = running" ;;
esac"#,
            );
        }
        for notifier in ["osascript", "notify-send"] {
            sandbox.script(
                notifier,
                &format!(r#"printf '%s\n' "$@" > "$HOME/{NOTIFIED}""#),
            );
        }
        sandbox
    }

    /// Adds an executable shell script to the sandbox's `bin`.
    fn script(&self, name: &str, body: &str) {
        let path = self.write(&format!("bin/{name}"), &format!("#!/bin/sh\n{body}\n"));
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn history_file(&self) -> PathBuf {
        self.path(".local/state/nap/history.jsonl")
    }

    fn history_lines(&self) -> Vec<serde_json::Value> {
        let text = fs::read_to_string(self.history_file()).unwrap_or_default();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.home.path().join(relative)
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn nap(&self) -> Command {
        // The sandbox's `bin` comes first, so its stand-ins win over anything
        // the system has under the same name.
        let path = format!("{}:/usr/bin:/bin", self.path("bin").display());
        let mut command = Command::new(env!("CARGO_BIN_EXE_nap"));
        command
            .env_clear()
            .env("HOME", self.home.path())
            .env("PATH", path)
            .env("TZ", "UTC")
            .current_dir(self.home.path());
        command
    }

    /// `nap` with the sandbox's config, ready for a subcommand.
    fn nap_with_config(&self) -> Command {
        self.write("nap.toml", VALID);
        let mut command = self.nap();
        command.args(["--config", "nap.toml"]);
        command
    }
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(command: &mut Command) -> Run {
    let Output {
        status,
        stdout,
        stderr,
    } = command.output().unwrap();
    Run {
        code: status.code(),
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
    }
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[test]
fn schema_prints_the_json_schema_of_the_config() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap().arg("schema"));
    assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""));
    let printed: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
    // The schema generated from the types is snapshotted by the manifest's own
    // tests; the binary must print exactly that.
    let snapshot = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/manifest/snapshots/nap__manifest__fixtures__schema_matches_the_types.snap"),
    )
    .unwrap();
    let (_, expected) = snapshot.split_once("\n---\n").unwrap();
    assert_eq!(
        printed,
        serde_json::from_str::<serde_json::Value>(expected).unwrap()
    );
    assert_eq!(printed["title"], "Nap config");
}

#[test]
fn schema_does_not_need_a_config_or_a_home() {
    let run = run(Command::new(env!("CARGO_BIN_EXE_nap"))
        .env_clear()
        .arg("schema"));
    assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""));
}

#[test]
fn check_accepts_a_valid_config_at_the_default_location() {
    let sandbox = Sandbox::new();
    let config = sandbox.write(".config/nap/nap.toml", VALID);
    let run = run(sandbox.nap().arg("check"));
    assert_eq!(run.stderr, "");
    assert_eq!(
        run.stdout,
        format!("`{}` is valid: 5 rules\n", config.display())
    );
    assert_eq!(run.code, Some(0));
}

#[test]
fn check_prefers_xdg_config_home_over_the_home_fallback() {
    let sandbox = Sandbox::new();
    sandbox.write(".config/nap/nap.toml", "not = \"used\"");
    let config = sandbox.write("xdg/nap/nap.toml", VALID);
    let run = run(sandbox
        .nap()
        .env("XDG_CONFIG_HOME", sandbox.path("xdg"))
        .arg("check"));
    assert_eq!(
        run.stdout,
        format!("`{}` is valid: 5 rules\n", config.display())
    );
    assert_eq!(run.code, Some(0));
}

#[test]
fn check_reads_nap_manifest_and_the_flag_overrides_it() {
    let sandbox = Sandbox::new();
    sandbox.write("from-env.toml", VALID);
    sandbox.write("from-flag.toml", "");

    let from_env = run(sandbox
        .nap()
        .env("NAP_CONFIG", "from-env.toml")
        .arg("check"));
    assert_eq!(from_env.stdout, "`from-env.toml` is valid: 5 rules\n");

    let from_flag = run(sandbox.nap().env("NAP_CONFIG", "from-env.toml").args([
        "check",
        "--config",
        "from-flag.toml",
    ]));
    assert_eq!(from_flag.stdout, "`from-flag.toml` is valid: 0 rules\n");
    assert_eq!(from_flag.code, Some(0));
}

#[test]
fn check_fails_when_the_config_file_is_missing() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap().args(["check", "--config", "nope.toml"]));
    assert_eq!(run.code, Some(1));
    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        "error: cannot read config file `nope.toml`: No such file or directory (os error 2)\n"
    );
}

#[test]
fn check_rejects_an_invalid_config() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap().current_dir(fixtures().join("invalid")).args([
        "check",
        "--config",
        "unknown-action-key.toml",
    ]));
    assert_eq!(run.code, Some(1));
    assert_eq!(run.stdout, "");
    insta::assert_snapshot!(run.stderr);
}

#[test]
fn check_reports_paths_and_programs_missing_from_the_machine() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "nap.toml",
        r#"[[rule]]
name = "reclaim-rust-targets"
trigger = { every = "6h" }
action = {
  exec = ["cargo-sweeep", "--time", "14", "-r", "~/code"],
  cwd = "~/cod",
}

[[rule]]
name = "inbox"
trigger = { watch = ["~/code", "/nonexistent/nap/inbox"] }
action = { exec = ["tool"] }
"#,
    );
    let run = run(sandbox.nap().args(["check", "--config", "nap.toml"]));
    assert_eq!(run.code, Some(1));
    assert_eq!(run.stdout, "");
    let home = regex_escape(&sandbox.home.path().display().to_string());
    insta::with_settings!({ filters => vec![(home.as_str(), "[HOME]")] }, {
        insta::assert_snapshot!(run.stderr);
    });
}

#[test]
fn a_command_is_required() {
    let sandbox = Sandbox::new();
    let run = run(&mut sandbox.nap());
    assert_eq!(run.code, Some(2));
    assert!(
        run.stderr.contains("Usage: nap"),
        "unexpected usage text: {}",
        run.stderr
    );
}

#[test]
fn run_executes_the_rule_and_records_it() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap_with_config().args(["run", "tidy"]));

    // The command's own output is passed through; nap's summary is on stderr.
    let code = sandbox.path("code").display().to_string();
    assert_eq!(run.stdout, format!("tool ran: -r {code}\n"));
    assert!(
        run.stderr.starts_with("rule `tidy` succeeded in "),
        "unexpected summary: {}",
        run.stderr
    );
    assert_eq!(run.code, Some(0));
    assert_eq!(
        fs::read_to_string(sandbox.path(TOOL_RAN)).unwrap(),
        format!("-r {code}\n")
    );

    let history = sandbox.history_lines();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["rule"], "tidy");
    assert_eq!(history[0]["reason"], "manual");
    assert_eq!(history[0]["result"]["status"], "success");
    assert!(history[0]["started_at"].is_string() && history[0]["duration_ms"].is_u64());
}

#[test]
fn a_dry_run_starts_no_process_and_records_nothing() {
    let sandbox = Sandbox::new();
    let dry = run(sandbox.nap_with_config().args(["run", "tidy", "--dry-run"]));
    assert_eq!((dry.code, dry.stderr.as_str()), (Some(0), ""));
    let home = regex_escape(&sandbox.home.path().display().to_string());
    insta::with_settings!({ filters => vec![(home.as_str(), "[HOME]")] }, {
        insta::assert_snapshot!(dry.stdout);
    });
    assert!(
        !sandbox.path(TOOL_RAN).exists(),
        "the dry run ran the command"
    );
    assert!(
        !sandbox.history_file().exists(),
        "the dry run wrote to the history"
    );

    // The same rule run for real leaves both traces, so their absence above
    // means something.
    let real = run(sandbox.nap_with_config().args(["run", "tidy"]));
    assert_eq!(real.code, Some(0));
    assert!(sandbox.path(TOOL_RAN).exists() && sandbox.history_file().exists());
}

#[test]
fn a_dry_run_shows_no_notification() {
    let sandbox = Sandbox::new();
    let dry = run(sandbox
        .nap_with_config()
        .args(["run", "--dry-run", "hello"]));
    assert_eq!(
        dry.stdout,
        "rule `hello` would show a notification:\n  title: hello\n  text: Welcome back\n\
         dry run: nothing was run and nothing was recorded\n"
    );
    assert!(
        !sandbox.path(NOTIFIED).exists(),
        "the dry run ran the notification tool"
    );
    assert!(!sandbox.history_file().exists());
}

#[test]
fn run_shows_a_notification_through_the_system_tool() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap_with_config().args(["run", "hello"]));
    assert!(
        run.stderr.starts_with("rule `hello` succeeded in "),
        "unexpected summary: {}",
        run.stderr
    );
    assert_eq!(run.code, Some(0));

    // Whichever tool this system uses, it was given the text and the title
    // (the rule's name, by default) as separate arguments.
    let arguments = fs::read_to_string(sandbox.path(NOTIFIED)).unwrap();
    let arguments: Vec<&str> = arguments.lines().collect();
    assert!(
        arguments.contains(&"Welcome back") && arguments.contains(&"hello"),
        "got {arguments:?}"
    );
    assert_eq!(sandbox.history_lines()[0]["result"]["status"], "success");
}

#[test]
fn run_fails_when_the_command_fails() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap_with_config().args(["run", "fails"]));
    assert_eq!(run.code, Some(1));
    assert!(
        run.stderr
            .starts_with("rule `fails` failed with exit code 1 after "),
        "unexpected summary: {}",
        run.stderr
    );
    let history = sandbox.history_lines();
    assert_eq!(
        history[0]["result"],
        serde_json::json!({ "status": "failed", "exit_code": 1 })
    );
}

#[test]
fn run_records_a_command_that_cannot_start() {
    let sandbox = Sandbox::new();
    // `nap check` would reject this config; `nap run` finds out the hard way.
    sandbox.write(
        "broken.toml",
        "[[rule]]\nname = \"missing-program\"\ntrigger = \"manual\"\naction = { exec = [\"~/bin/not-there\"] }\n",
    );
    let run = run(sandbox
        .nap()
        .args(["run", "missing-program", "--config", "broken.toml"]));
    assert_eq!(run.code, Some(1));
    let program = sandbox.path("bin/not-there").display().to_string();
    assert_eq!(
        run.stderr,
        format!(
            "rule `missing-program` could not run: cannot start `{program}`: No such file or directory (os error 2)\n"
        )
    );
    assert_eq!(sandbox.history_lines()[0]["result"]["status"], "error");
}

#[test]
fn run_stops_a_command_at_its_timeout() {
    let sandbox = Sandbox::new();
    let started = Instant::now();
    let run = run(sandbox.nap_with_config().args(["run", "slow"]));
    let elapsed = started.elapsed();

    assert_eq!(run.code, Some(1));
    assert_eq!(
        run.stderr,
        "rule `slow` timed out after 1s and was stopped\n"
    );
    assert!(
        elapsed >= Duration::from_secs(1) && elapsed < Duration::from_secs(15),
        "took {elapsed:?}"
    );
    let history = sandbox.history_lines();
    assert_eq!(
        history[0]["result"],
        serde_json::json!({ "status": "timed_out", "timeout_ms": 1000 })
    );
}

#[test]
fn run_stops_the_command_when_interrupted() {
    let sandbox = Sandbox::new();
    let child = sandbox
        .nap_with_config()
        .args(["run", "waits"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Wait until the rule's command is really running, then press "Ctrl-C".
    let give_up = Instant::now() + Duration::from_secs(20);
    while !sandbox.path("waiting").exists() {
        assert!(Instant::now() < give_up, "the rule's command never started");
        thread::sleep(Duration::from_millis(10));
    }
    let interrupted = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupted.success());

    let started = Instant::now();
    let output = child.wait_with_output().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "took {:?} to stop",
        started.elapsed()
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("rule `waits` was interrupted after "),
        "unexpected summary: {stderr}"
    );
    assert_eq!(
        sandbox.history_lines()[0]["result"]["status"],
        "interrupted"
    );
}

#[test]
fn run_rejects_an_unknown_rule() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap_with_config().args(["run", "nope"]));
    assert_eq!(run.code, Some(1));
    assert_eq!(
        run.stderr,
        "error: no rule named `nope` in `nap.toml`; its rules are `tidy`, `hello`, `fails`, `slow`, `waits`\n"
    );
    assert!(!sandbox.history_file().exists());

    sandbox.write("empty.toml", "");
    let run = self::run(
        sandbox
            .nap()
            .args(["run", "nope", "--config", "empty.toml"]),
    );
    assert_eq!(
        run.stderr,
        "error: no rule named `nope`: `empty.toml` has no rules\n"
    );
}

#[test]
fn run_refuses_an_invalid_config() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap().current_dir(fixtures().join("invalid")).args([
        "run",
        "typo",
        "--config",
        "unknown-action-key.toml",
    ]));
    assert_eq!(run.code, Some(1));
    assert!(
        run.stderr
            .ends_with("error: `unknown-action-key.toml` has 1 error\n"),
        "got: {}",
        run.stderr
    );
    assert!(!sandbox.history_file().exists());
}

#[test]
fn history_lists_past_runs_and_filters_by_rule() {
    let sandbox = Sandbox::new();
    assert_eq!(
        run(sandbox.nap().arg("history")).stdout,
        "No runs recorded yet.\n"
    );

    for rule in ["tidy", "fails", "tidy"] {
        run(sandbox.nap_with_config().args(["run", rule]));
    }

    let all = run(sandbox.nap().arg("history"));
    assert_eq!((all.code, all.stderr.as_str()), (Some(0), ""));
    let rows: Vec<Vec<&str>> = all
        .stdout
        .lines()
        .map(|line| line.split_whitespace().collect())
        .collect();
    assert_eq!(rows.len(), 4, "unexpected history:\n{}", all.stdout);
    assert_eq!(rows[0], ["WHEN", "RULE", "WHY", "TOOK", "RESULT"]);
    // Each row: date, time, rule, why, took, result…
    let summary: Vec<(&str, &str, &[&str])> = rows[1..]
        .iter()
        .map(|row| (row[2], row[3], &row[5..]))
        .collect();
    assert_eq!(
        summary,
        [
            ("tidy", "manual", &["ok"][..]),
            ("fails", "manual", &["exit", "code", "1"][..]),
            ("tidy", "manual", &["ok"][..]),
        ]
    );

    let only_fails = run(sandbox.nap().args(["history", "fails"]));
    assert_eq!(only_fails.stdout.lines().count(), 2);
    assert!(only_fails.stdout.contains("exit code 1") && !only_fails.stdout.contains("tidy"));

    let never_ran = run(sandbox.nap().args(["history", "hello"]));
    assert_eq!(never_ran.stdout, "No runs of `hello` recorded yet.\n");
}

#[test]
fn history_shows_times_in_the_local_time_zone() {
    let sandbox = Sandbox::new();
    sandbox.write(
        ".local/state/nap/history.jsonl",
        r#"{"rule":"tidy","started_at":"2026-11-28T23:30:00Z","duration_ms":1500,"reason":"manual","result":{"status":"success"}}
"#,
    );
    let utc = run(sandbox.nap().arg("history"));
    assert_eq!(
        utc.stdout,
        "WHEN                 RULE  WHY     TOOK  RESULT\n2026-11-28 23:30:00  tidy  manual  1.5s  ok\n"
    );
    let tokyo = run(sandbox.nap().env("TZ", "Asia/Tokyo").arg("history"));
    assert!(
        tokyo.stdout.contains("2026-11-29 08:30:00  tidy"),
        "unexpected history:\n{}",
        tokyo.stdout
    );
}

#[test]
fn history_honors_xdg_state_home_and_skips_damaged_lines() {
    let sandbox = Sandbox::new();
    run(sandbox
        .nap_with_config()
        .env("XDG_STATE_HOME", sandbox.path("state"))
        .args(["run", "tidy"]));
    let file = sandbox.path("state/nap/history.jsonl");
    assert!(file.exists() && !sandbox.history_file().exists());

    let mut text = fs::read_to_string(&file).unwrap();
    text.push_str("{\"rule\":\"cut sho\n");
    fs::write(&file, text).unwrap();

    let history = run(sandbox
        .nap()
        .env("XDG_STATE_HOME", sandbox.path("state"))
        .arg("history"));
    assert_eq!(history.code, Some(0));
    assert_eq!(history.stdout.lines().count(), 2);
    assert_eq!(
        history.stderr,
        format!(
            "warning: skipped line 2 of `{}`, which is not valid history\n",
            file.display()
        )
    );
}

/// A running `nap daemon`, stopped when the test ends whether it passes or
/// fails, so no test leaves a scheduler behind.
struct Daemon {
    child: Option<Child>,
}

impl Daemon {
    fn start(command: &mut Command) -> Self {
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self { child: Some(child) }
    }

    fn terminate(child: &Child) {
        let killed = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(killed.success(), "could not signal the daemon");
    }

    /// Asks the daemon to stop, the way launchd and systemd do, and returns
    /// what it printed.
    fn stop(mut self) -> Run {
        let child = self.child.take().unwrap();
        Self::terminate(&child);
        let Output {
            status,
            stdout,
            stderr,
        } = child.wait_with_output().unwrap();
        Run {
            code: status.code(),
            stdout: String::from_utf8(stdout).unwrap(),
            stderr: String::from_utf8(stderr).unwrap(),
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            Self::terminate(&child);
            let _ = child.wait();
        }
    }
}

/// Waits for `condition`, failing the test if it takes unreasonably long.
fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let give_up = Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(Instant::now() < give_up, "gave up waiting for {what}");
        thread::sleep(Duration::from_millis(25));
    }
}

fn runs_of(history: &[serde_json::Value], rule: &str) -> usize {
    history
        .iter()
        .filter(|record| record["rule"] == rule)
        .count()
}

fn rule(name: &str, trigger: &str, action: &str) -> String {
    format!("[[rule]]\nname = \"{name}\"\ntrigger = {trigger}\naction = {action}\n\n")
}

#[test]
fn daemon_runs_rules_when_they_are_due() {
    let sandbox = Sandbox::new();
    let config = [
        rule(
            "tick",
            r#"{ every = "1s" }"#,
            r#"{ exec = ["tool", "tick"] }"#,
        ),
        rule("hello", r#""login""#, r#"{ exec = ["tool", "hello"] }"#),
        rule("by-hand", r#""manual""#, r#"{ exec = ["tool", "never"] }"#),
    ];
    sandbox.write("nap.toml", &config.concat());

    let daemon = Daemon::start(sandbox.nap().args(["--config", "nap.toml", "daemon"]));
    eventually("two interval runs and the login run", || {
        let history = sandbox.history_lines();
        runs_of(&history, "tick") >= 2 && runs_of(&history, "hello") == 1
    });
    let stopped = daemon.stop();

    assert_eq!(stopped.code, Some(0), "stderr: {}", stopped.stderr);
    assert!(
        stopped.stdout.contains("tool ran: tick") && stopped.stdout.contains("tool ran: hello")
    );
    for expected in [
        "nap daemon started",
        "loaded `nap.toml`: 3 rules",
        "rule `tick` is due (every)",
        "rule `hello` is due (login)",
        "rule `tick` succeeded in ",
        "nap daemon stopped",
    ] {
        assert!(
            stopped.stderr.contains(expected),
            "no {expected:?} in the log:\n{}",
            stopped.stderr
        );
    }

    let history = sandbox.history_lines();
    assert_eq!(runs_of(&history, "by-hand"), 0);
    for record in &history {
        let expected = if record["rule"] == "tick" {
            "every"
        } else {
            "login"
        };
        assert_eq!(record["reason"], expected);
        assert_eq!(record["result"]["status"], "success");
    }
}

#[test]
fn daemon_counts_an_interval_from_a_run_it_did_not_start() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "nap.toml",
        &rule("hourly", r#"{ every = "1h" }"#, r#"{ exec = ["tool"] }"#),
    );
    let by_hand = run(sandbox
        .nap()
        .args(["--config", "nap.toml", "run", "hourly"]));
    assert_eq!(by_hand.code, Some(0));

    let log = sandbox.path("daemon.log");
    let daemon = Daemon::start(sandbox.nap().args([
        "--config",
        "nap.toml",
        "daemon",
        "--log-file",
        "daemon.log",
    ]));
    eventually("the daemon to load the config", || {
        fs::read_to_string(&log).is_ok_and(|log| log.contains("loaded `nap.toml`: 1 rule"))
    });
    thread::sleep(Duration::from_millis(500));
    assert_eq!(daemon.stop().code, Some(0));

    // The rule ran a moment ago, so it is not due for another hour.
    let history = sandbox.history_lines();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["reason"], "manual");
    assert!(!fs::read_to_string(&log).unwrap().contains(" is due "));
}

#[test]
fn daemon_runs_a_rule_when_its_watched_path_changes() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(sandbox.path("inbox/deep")).unwrap();
    sandbox.write(
        "nap.toml",
        &rule(
            "inbox",
            r#"{ watch = ["~/inbox"] }"#,
            r#"{ exec = ["tool", "seen"] }"#,
        ),
    );

    let log = sandbox.path("daemon.log");
    let daemon = Daemon::start(sandbox.nap().args([
        "--config",
        "nap.toml",
        "daemon",
        "--log-file",
        "daemon.log",
    ]));
    eventually("the daemon to load the config", || {
        fs::read_to_string(&log).is_ok_and(|log| log.contains("loaded `nap.toml`: 1 rule"))
    });
    thread::sleep(Duration::from_millis(500));
    assert!(
        sandbox.history_lines().is_empty(),
        "the watch rule ran before anything changed"
    );

    // Drop a file in, then leave the directory quiet for longer than the
    // debounce period. Repeat in case the watcher was not listening yet.
    let mut dropped = 0;
    eventually("the watch rule to run", || {
        dropped += 1;
        fs::write(sandbox.path(&format!("inbox/deep/file-{dropped}")), "").unwrap();
        let quiet_until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < quiet_until && sandbox.history_lines().is_empty() {
            thread::sleep(Duration::from_millis(50));
        }
        !sandbox.history_lines().is_empty()
    });
    assert_eq!(daemon.stop().code, Some(0));

    let history = sandbox.history_lines();
    assert_eq!(history[0]["rule"], "inbox");
    assert_eq!(history[0]["reason"], "watch");
    // With a log file, the command's output goes there too.
    let log = fs::read_to_string(&log).unwrap();
    assert!(
        log.contains("rule `inbox` is due (watch)") && log.contains("tool ran: seen"),
        "log:\n{log}"
    );
}

#[test]
fn daemon_reloads_the_config_and_survives_a_broken_edit() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "nap.toml",
        &rule("by-hand", r#""manual""#, r#"{ exec = ["tool"] }"#),
    );
    let log = sandbox.path("daemon.log");
    let logged = |text: &str| fs::read_to_string(&log).is_ok_and(|log| log.contains(text));

    let daemon = Daemon::start(sandbox.nap().args([
        "--config",
        "nap.toml",
        "daemon",
        "--log-file",
        "daemon.log",
    ]));
    eventually("the daemon to load the config", || {
        logged("loaded `nap.toml`: 1 rule")
    });

    // An edit that does not load is reported and changes nothing.
    sandbox.write(
        "nap.toml",
        "[[rule]]\nname = \"broken\"\ntrigger = \"sometimes\"\n",
    );
    eventually("the broken edit to be reported", || {
        logged("still using the 1 rule(s) loaded before")
    });
    assert!(
        logged("unknown trigger `sometimes`"),
        "the log does not say what is wrong"
    );
    assert!(sandbox.history_lines().is_empty());

    // A good edit takes effect without restarting anything.
    sandbox.write(
        "nap.toml",
        &rule(
            "added",
            r#"{ every = "1s" }"#,
            r#"{ exec = ["tool", "added"] }"#,
        ),
    );
    eventually("the added rule to run", || {
        runs_of(&sandbox.history_lines(), "added") >= 1
    });
    assert_eq!(daemon.stop().code, Some(0));
}

#[test]
fn only_one_daemon_runs_at_a_time() {
    let sandbox = Sandbox::new();
    sandbox.write("nap.toml", "");
    let log = sandbox.path("daemon.log");
    let first = Daemon::start(sandbox.nap().args([
        "--config",
        "nap.toml",
        "daemon",
        "--log-file",
        "daemon.log",
    ]));
    eventually("the first daemon to start", || {
        fs::read_to_string(&log).is_ok_and(|log| log.contains("nap daemon started"))
    });

    let second = run(sandbox.nap().args(["--config", "nap.toml", "daemon"]));
    assert_eq!(second.code, Some(1));
    assert_eq!(
        second.stderr,
        "error: another `nap daemon` is already running\n"
    );
    assert_eq!(first.stop().code, Some(0));
}

#[test]
fn stopping_the_daemon_stops_the_rules_it_is_running() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "nap.toml",
        &rule("waits", r#""login""#, r#"{ exec = ["waiter"] }"#),
    );
    let daemon = Daemon::start(sandbox.nap().args(["--config", "nap.toml", "daemon"]));
    eventually("the rule's command to start", || {
        sandbox.path("waiting").exists()
    });

    let started = Instant::now();
    let stopped = daemon.stop();
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "took {:?} to stop",
        started.elapsed()
    );
    assert_eq!(stopped.code, Some(0), "stderr: {}", stopped.stderr);
    assert!(
        stopped
            .stderr
            .contains("rule `waits` was interrupted after "),
        "log:\n{}",
        stopped.stderr
    );
    assert_eq!(
        sandbox.history_lines()[0]["result"]["status"],
        "interrupted"
    );
}

#[test]
fn daemon_waits_for_a_config_that_does_not_exist_yet() {
    let sandbox = Sandbox::new();
    let log = sandbox.path("daemon.log");
    let logged = |text: &str| fs::read_to_string(&log).is_ok_and(|log| log.contains(text));
    let daemon = Daemon::start(sandbox.nap().args([
        "--config",
        "nap.toml",
        "daemon",
        "--log-file",
        "daemon.log",
    ]));
    eventually("the missing config to be reported", || {
        logged("cannot read config file `nap.toml`")
    });

    sandbox.write(
        "nap.toml",
        &rule("tick", r#"{ every = "1s" }"#, r#"{ exec = ["tool"] }"#),
    );
    eventually("the rule to run once the config exists", || {
        !sandbox.history_lines().is_empty()
    });
    assert_eq!(daemon.stop().code, Some(0));
}

/// The unit file `nap service install` writes in the sandbox, whichever
/// service manager this system has.
fn installed_unit(sandbox: &Sandbox) -> Option<PathBuf> {
    [
        "Library/LaunchAgents/nap.daemon.plist",
        ".config/systemd/user/nap.service",
    ]
    .map(|unit| sandbox.path(unit))
    .into_iter()
    .find(|unit| unit.exists())
}

#[test]
fn service_install_status_and_uninstall() {
    let sandbox = Sandbox::new();
    let path = format!("{}:/usr/bin:/bin", sandbox.path("bin").display());

    let before = run(sandbox.nap().args(["service", "status"]));
    assert_eq!(before.code, Some(1));
    assert!(
        before
            .stdout
            .contains("(not installed)\nscheduler: not running\n"),
        "got: {}",
        before.stdout
    );
    assert!(installed_unit(&sandbox).is_none());

    let install = run(sandbox.nap().args(["service", "install"]));
    assert_eq!((install.code, install.stderr.as_str()), (Some(0), ""));
    let unit = installed_unit(&sandbox).expect("a unit file was written");
    for expected in [
        format!("installed `{}`\n", unit.display()),
        "the scheduler is running and will start at every login\n".to_owned(),
        format!("commands are looked up on PATH={path}\n"),
        "its log: ".to_owned(),
    ] {
        assert!(
            install.stdout.contains(&expected),
            "no {expected:?} in: {}",
            install.stdout
        );
    }

    // The unit runs this very executable as the daemon, with this PATH.
    let text = fs::read_to_string(&unit).unwrap();
    assert!(
        text.contains(env!("CARGO_BIN_EXE_nap")),
        "the unit does not run this nap:\n{text}"
    );
    assert!(
        text.contains("daemon") && text.contains(&path),
        "unexpected unit:\n{text}"
    );
    assert!(
        !text.contains("--config"),
        "a config was pinned though none was given:\n{text}"
    );
    let calls = fs::read_to_string(sandbox.path("service-calls")).unwrap();
    assert!(
        calls.contains("bootstrap") || calls.contains("restart"),
        "the service was not started: {calls}"
    );

    let status = run(sandbox.nap().args(["service", "status"]));
    assert_eq!(status.code, Some(0));
    assert_eq!(
        status.stdout,
        format!(
            "service file: `{}` (installed)\nscheduler: running\nrecorded PATH: {path}\n",
            unit.display()
        )
    );

    // From a shell with another PATH, status points out the difference.
    let elsewhere = run(sandbox
        .nap()
        .env("PATH", format!("{path}:/opt/extra"))
        .args(["service", "status"]));
    assert!(
        elsewhere.stdout.contains("this differs from the PATH here"),
        "got: {}",
        elsewhere.stdout
    );

    let uninstall = run(sandbox.nap().args(["service", "uninstall"]));
    assert_eq!(uninstall.code, Some(0));
    assert!(
        uninstall
            .stdout
            .starts_with(&format!("removed `{}`\n", unit.display()))
    );
    assert!(!unit.exists());
    assert_eq!(run(sandbox.nap().args(["service", "status"])).code, Some(1));

    let again = run(sandbox.nap().args(["service", "uninstall"]));
    assert_eq!(again.code, Some(0));
    assert!(
        again.stdout.starts_with("nothing to remove: "),
        "got: {}",
        again.stdout
    );
}

#[test]
fn service_install_pins_an_explicit_config_and_the_xdg_directories() {
    let sandbox = Sandbox::new();
    sandbox.write("mine.toml", "");
    let state = sandbox.path("state");
    let install = run(sandbox.nap().env("XDG_STATE_HOME", &state).args([
        "service",
        "install",
        "--config",
        "mine.toml",
    ]));
    assert_eq!(install.code, Some(0), "stderr: {}", install.stderr);

    let text = fs::read_to_string(installed_unit(&sandbox).unwrap()).unwrap();
    // The relative path was made absolute. (The sandbox may sit behind a
    // symlink, so compare the end of the path.)
    assert!(text.contains("--config"), "no config in the unit:\n{text}");
    assert!(
        text.contains("/mine.toml") && !text.contains(">mine.toml<"),
        "config not absolute:\n{text}"
    );
    assert!(
        text.contains("XDG_STATE_HOME") && text.contains(&state.display().to_string()),
        "unit:\n{text}"
    );
}

/// Two rules that differ only in a condition on free space: one that can
/// never hold and one that always does, whatever the machine.
fn conditional_rules(trigger: &str) -> String {
    [
        rule(
            "never",
            trigger,
            "{ exec = [\"tool\", \"never\"] }\nwhen = { disk-free = { below = \"1B\" } }",
        ),
        rule(
            "always",
            trigger,
            "{ exec = [\"tool\", \"always\"] }\nwhen = { disk-free = { above = \"1B\" } }",
        ),
    ]
    .concat()
}

#[test]
fn daemon_skips_a_rule_whose_condition_does_not_hold() {
    let sandbox = Sandbox::new();
    sandbox.write("nap.toml", &conditional_rules(r#"{ every = "1s" }"#));
    let log = sandbox.path("daemon.log");

    let daemon = Daemon::start(sandbox.nap().args([
        "--config",
        "nap.toml",
        "daemon",
        "--log-file",
        "daemon.log",
    ]));
    eventually("two runs of the rule whose condition holds", || {
        runs_of(&sandbox.history_lines(), "always") >= 2
    });
    assert_eq!(daemon.stop().code, Some(0));

    // The other rule came due just as often, was skipped each time, and
    // left nothing in the history.
    let history = sandbox.history_lines();
    assert_eq!(runs_of(&history, "never"), 0);
    let log = fs::read_to_string(&log).unwrap();
    let skips = log
        .matches("rule `never` skipped: its `when` condition does not hold (disk-free of `")
        .count();
    assert!(
        skips >= 2,
        "expected the rule to be skipped at least twice:\n{log}"
    );
    assert!(
        log.contains("wanted below 1B)"),
        "the log does not say which fact was in the way:\n{log}"
    );
}

#[test]
fn run_ignores_the_condition_and_a_dry_run_shows_it() {
    let sandbox = Sandbox::new();
    sandbox.write("nap.toml", &conditional_rules(r#""manual""#));

    let dry = run(sandbox
        .nap()
        .args(["--config", "nap.toml", "run", "never", "--dry-run"]));
    assert_eq!((dry.code, dry.stderr.as_str()), (Some(0), ""));
    let home = regex_escape(&sandbox.home.path().display().to_string());
    let filters = vec![
        (home.as_str(), "[HOME]"),
        (r"is [0-9.]+[A-Za-z]+,", "is [FREE],"),
    ];
    insta::with_settings!({ filters => filters }, {
        insta::assert_snapshot!(dry.stdout);
    });
    assert!(!sandbox.history_file().exists());

    let holds = run(sandbox
        .nap()
        .args(["--config", "nap.toml", "run", "always", "--dry-run"]));
    assert!(
        holds
            .stdout
            .contains("its `when` condition holds right now:\n  ✓ disk-free of `"),
        "got: {}",
        holds.stdout
    );

    // Asked for by hand, the rule runs even though its condition does not hold.
    let forced = run(sandbox.nap().args(["--config", "nap.toml", "run", "never"]));
    assert_eq!(forced.code, Some(0));
    assert_eq!(forced.stdout, "tool ran: never\n");
    assert_eq!(runs_of(&sandbox.history_lines(), "never"), 1);
}

/// Lays out three "projects" under `~/code`, each marked by a `Cargo.toml`
/// and holding a `target` of a different size, plus one directory that is
/// not a project and one project with no `target`. Adds a `visit` program
/// that notes where it ran and fails in a directory holding a file `broken`.
fn projects(sandbox: &Sandbox) {
    for (name, target_bytes) in [("alpha", 20), ("bravo", 300), ("charlie", 4)] {
        sandbox.write(&format!("code/{name}/Cargo.toml"), "");
        sandbox.write(
            &format!("code/{name}/target/artifact"),
            &"x".repeat(target_bytes),
        );
    }
    sandbox.write("code/notes/README.md", "");
    sandbox.write("code/untouched/Cargo.toml", "");
    sandbox.script(
        "visit",
        r#"echo "${PWD##*/} ${NAP_ITEM##*/} $*" >> "$HOME/visited"
[ ! -f broken ]"#,
    );
}

fn visited(sandbox: &Sandbox) -> Vec<String> {
    let text = fs::read_to_string(sandbox.path("visited")).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

const FOR_EACH: &str = r#"[[rule]]
name = "sweep"
trigger = "manual"
for-each = {
  dir = { under = "~/code", containing = "Cargo.toml" },
  measure = "target",
  where = { size = { above = "10B" } },
  first = "largest",
}
action = { exec = ["visit", "clean"] }
"#;

#[test]
fn run_applies_the_action_in_each_item_in_order() {
    let sandbox = Sandbox::new();
    projects(&sandbox);
    sandbox.write("nap.toml", FOR_EACH);

    let run = run(sandbox.nap().args(["--config", "nap.toml", "run", "sweep"]));
    assert_eq!(run.code, Some(0), "stderr: {}", run.stderr);

    // `charlie` is too small and `untouched` has no `target`; the other two
    // are visited largest first, each as the working directory and as
    // `NAP_ITEM`, with the command's own arguments unchanged.
    assert_eq!(
        visited(&sandbox),
        ["bravo bravo clean", "alpha alpha clean"]
    );
    let lines: Vec<&str> = run.stderr.lines().collect();
    assert_eq!(lines.len(), 3, "unexpected output: {}", run.stderr);
    assert!(
        lines[0].trim_start().starts_with("ok  ") && lines[0].contains("/code/bravo ("),
        "{}",
        lines[0]
    );
    assert!(lines[1].contains("/code/alpha ("), "{}", lines[1]);
    assert!(
        lines[2].starts_with("rule `sweep` succeeded in 2 items in "),
        "{}",
        lines[2]
    );

    let history = sandbox.history_lines();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["result"]["status"], "success");
    let items = history[0]["items"].as_array().unwrap();
    let names: Vec<&str> = items
        .iter()
        .map(|item| item["path"].as_str().unwrap().rsplit('/').next().unwrap())
        .collect();
    assert_eq!(names, ["bravo", "alpha"]);
    assert!(
        items
            .iter()
            .all(|item| item["result"]["status"] == "success" && item["duration_ms"].is_u64())
    );

    let table = self::run(sandbox.nap().arg("history"));
    assert!(
        table.stdout.contains("ok (2 items)"),
        "unexpected history:\n{}",
        table.stdout
    );
}

#[test]
fn a_for_each_dry_run_lists_the_items_and_touches_nothing() {
    let sandbox = Sandbox::new();
    projects(&sandbox);
    sandbox.write("nap.toml", FOR_EACH);

    let dry = run(sandbox
        .nap()
        .args(["--config", "nap.toml", "run", "sweep", "--dry-run"]));
    assert_eq!((dry.code, dry.stderr.as_str()), (Some(0), ""));
    let home = regex_escape(&sandbox.home.path().display().to_string());
    let filters = vec![
        (home.as_str(), "[HOME]"),
        (r"modified \d+[smhd] ago", "modified [AGE] ago"),
    ];
    insta::with_settings!({ filters => filters }, {
        insta::assert_snapshot!(dry.stdout);
    });
    assert!(visited(&sandbox).is_empty(), "the dry run ran the command");
    assert!(
        !sandbox.history_file().exists(),
        "the dry run wrote to the history"
    );
}

#[test]
fn daemon_runs_a_for_each_rule_when_it_is_due() {
    let sandbox = Sandbox::new();
    projects(&sandbox);
    sandbox.write("nap.toml", &FOR_EACH.replace("\"manual\"", "\"login\""));

    let daemon = Daemon::start(sandbox.nap().args(["--config", "nap.toml", "daemon"]));
    eventually("the for-each rule to run", || {
        !sandbox.history_lines().is_empty()
    });
    let stopped = daemon.stop();
    assert_eq!(stopped.code, Some(0));
    assert_eq!(
        visited(&sandbox),
        ["bravo bravo clean", "alpha alpha clean"]
    );
    assert!(
        stopped
            .stderr
            .contains("rule `sweep` succeeded in 2 items in "),
        "log:\n{}",
        stopped.stderr
    );
    assert_eq!(sandbox.history_lines()[0]["reason"], "login");
}

fn regex_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if !character.is_ascii_alphanumeric() && character != '/' && character != '_' {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or_else(|error| panic!("not JSON ({error}):\n{text}"))
}

#[test]
fn check_json_reports_a_valid_config() {
    let sandbox = Sandbox::new();
    let run = run(sandbox.nap_with_config().args(["check", "--json"]));
    assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""));
    assert_eq!(
        json(&run.stdout),
        serde_json::json!({ "file": "nap.toml", "valid": true, "rules": 5, "errors": [] })
    );
}

#[test]
fn check_json_reports_each_problem_with_its_place() {
    let sandbox = Sandbox::new();
    let invalid = run(sandbox.nap().current_dir(fixtures().join("invalid")).args([
        "check",
        "--json",
        "--config",
        "unknown-action-key.toml",
    ]));
    assert_eq!((invalid.code, invalid.stderr.as_str()), (Some(1), ""));
    insta::assert_snapshot!(invalid.stdout);

    // Problems found on the machine come out the same way.
    sandbox.write(
        "nap.toml",
        "[[rule]]\nname = \"r\"\ntrigger = \"manual\"\naction = { exec = [\"nope\"] }\n",
    );
    let missing = run(sandbox
        .nap()
        .args(["check", "--json", "--config", "nap.toml"]));
    assert_eq!(missing.code, Some(1));
    let report = json(&missing.stdout);
    assert_eq!(report["valid"], false);
    assert_eq!(
        report["errors"][0]["message"],
        "rule `r`: program `nope` was not found on `PATH`"
    );
    assert_eq!(
        (&report["errors"][0]["line"], &report["errors"][0]["column"]),
        (&4.into(), &20.into())
    );
}

#[test]
fn a_json_dry_run_shows_the_command_and_the_condition_and_does_nothing() {
    let sandbox = Sandbox::new();
    let dry = run(sandbox
        .nap_with_config()
        .args(["run", "tidy", "--dry-run", "--json"]));
    assert_eq!((dry.code, dry.stderr.as_str()), (Some(0), ""));
    let home = regex_escape(&sandbox.home.path().display().to_string());
    insta::with_settings!({ filters => vec![(home.as_str(), "[HOME]")] }, {
        insta::assert_snapshot!(dry.stdout);
    });
    assert!(
        !sandbox.path(TOOL_RAN).exists(),
        "the dry run ran the command"
    );
    assert!(
        !sandbox.history_file().exists(),
        "the dry run wrote to the history"
    );

    let notify = run(sandbox
        .nap_with_config()
        .args(["run", "hello", "--dry-run", "--json"]));
    assert_eq!(
        json(&notify.stdout),
        serde_json::json!({
            "rule": "hello",
            "actions": [{ "notify": { "title": "hello", "body": "Welcome back" } }],
        })
    );
    assert!(
        !sandbox.path(NOTIFIED).exists(),
        "the dry run showed a notification"
    );

    sandbox.write("nap.toml", &conditional_rules(r#""manual""#));
    let never = run(sandbox.nap().args([
        "--config",
        "nap.toml",
        "run",
        "never",
        "--dry-run",
        "--json",
    ]));
    let when = &json(&never.stdout)["when"];
    assert_eq!(when["holds"], false);
    assert_eq!(when["checks"][0]["holds"], false);
    assert!(
        when["checks"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("disk-free of `")
    );
}

#[test]
fn a_json_for_each_dry_run_lists_the_items_in_order() {
    let sandbox = Sandbox::new();
    projects(&sandbox);
    sandbox.write("nap.toml", FOR_EACH);
    let dry = run(sandbox.nap().args([
        "--config",
        "nap.toml",
        "run",
        "sweep",
        "--dry-run",
        "--json",
    ]));
    assert_eq!((dry.code, dry.stderr.as_str()), (Some(0), ""));
    let home = regex_escape(&sandbox.home.path().display().to_string());
    let filters = vec![
        (home.as_str(), "[HOME]"),
        (r#""age_ms": \d+"#, r#""age_ms": [AGE]"#),
    ];
    insta::with_settings!({ filters => filters }, {
        insta::assert_snapshot!(dry.stdout);
    });
    assert!(visited(&sandbox).is_empty(), "the dry run ran the command");
}

#[test]
fn json_needs_a_dry_run_and_config_errors_come_out_as_json() {
    let sandbox = Sandbox::new();
    let live = run(sandbox.nap_with_config().args(["run", "tidy", "--json"]));
    assert_eq!(live.code, Some(2));
    assert!(live.stderr.contains("--dry-run"), "got: {}", live.stderr);
    assert!(!sandbox.path(TOOL_RAN).exists());

    sandbox.write("nap.toml", "[[rule]]\nname = \"r\"\n");
    let invalid =
        run(sandbox
            .nap()
            .args(["--config", "nap.toml", "run", "r", "--dry-run", "--json"]));
    assert_eq!((invalid.code, invalid.stderr.as_str()), (Some(1), ""));
    assert_eq!(json(&invalid.stdout)["valid"], false);
}

#[test]
fn history_json_prints_the_records_as_stored() {
    let sandbox = Sandbox::new();
    let empty = run(sandbox.nap().args(["history", "--json"]));
    assert_eq!((empty.code, empty.stdout.as_str()), (Some(0), ""));

    for rule in ["tidy", "fails"] {
        run(sandbox.nap_with_config().args(["run", rule]));
    }
    let all = run(sandbox.nap().args(["history", "--json"]));
    assert_eq!((all.code, all.stderr.as_str()), (Some(0), ""));
    let stored = fs::read_to_string(sandbox.history_file()).unwrap();
    assert_eq!(all.stdout, stored);

    let fails = run(sandbox.nap().args(["history", "fails", "--json"]));
    let lines: Vec<serde_json::Value> = fails.stdout.lines().map(json).collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(
        lines[0]["result"],
        serde_json::json!({ "status": "failed", "exit_code": 1 })
    );
}

#[test]
fn next_says_when_each_rule_is_due_from_its_last_run() {
    let sandbox = Sandbox::new();
    let before = run(sandbox.nap_with_config().args(["next", "--json"]));
    assert_eq!((before.code, before.stderr.as_str()), (Some(0), ""));
    let report = json(&before.stdout);
    let next: Vec<(&str, &serde_json::Value)> = report["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rule| (rule["rule"].as_str().unwrap(), &rule["next"]))
        .collect();
    assert_eq!(
        next,
        [
            ("tidy", &"now".into()),
            ("hello", &"at_login".into()),
            ("fails", &"manual".into()),
            ("slow", &"manual".into()),
            ("waits", &"manual".into()),
        ]
    );
    assert_eq!(
        report["rules"][0]["trigger"],
        serde_json::json!({ "every": "6h" })
    );
    assert!(report["rules"][0].get("last_start").is_none());

    // A run by hand counts: the next one is due one interval later.
    run(sandbox.nap_with_config().args(["run", "tidy"]));
    let started = sandbox.history_lines()[0]["started_at"]
        .as_str()
        .unwrap()
        .to_owned();
    let after = run(sandbox.nap_with_config().args(["next", "tidy", "--json"]));
    let report = json(&after.stdout);
    assert_eq!(report["rules"].as_array().unwrap().len(), 1);
    assert_eq!(report["rules"][0]["last_start"], started.as_str());
    let due: jiff::Timestamp = report["rules"][0]["next"]["at"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let started: jiff::Timestamp = started.parse().unwrap();
    assert_eq!(
        due.duration_since(started),
        jiff::SignedDuration::from_hours(6)
    );

    // Nothing was run or recorded by asking.
    assert_eq!(sandbox.history_lines().len(), 1);

    let text = run(sandbox.nap_with_config().arg("next"));
    assert_eq!((text.code, text.stderr.as_str()), (Some(0), ""));
    let first = text.stdout.lines().next().unwrap();
    assert_eq!(
        first.split_whitespace().collect::<Vec<_>>(),
        ["RULE", "TRIGGER", "LAST", "RUN", "NEXT"]
    );
    assert!(text.stdout.contains("only by `nap run`"), "{}", text.stdout);

    let unknown = run(sandbox.nap_with_config().args(["next", "nope"]));
    assert_eq!(unknown.code, Some(1));
    assert!(
        unknown.stderr.contains("no rule named `nope`"),
        "{}",
        unknown.stderr
    );
}

#[test]
fn a_confirmed_rule_runs_only_after_nap_confirm() {
    let sandbox = Sandbox::new();
    let config = [
        rule(
            "yes",
            r#""login""#,
            r#"{ exec = ["tool", "yes"], confirm = { within = "5m" } }"#,
        ),
        rule(
            "no",
            r#""login""#,
            r#"{ exec = ["tool", "no"], confirm = { within = "5m" } }"#,
        ),
        rule(
            "late",
            r#""login""#,
            r#"{ exec = ["tool", "late"], confirm = { within = "1s" } }"#,
        ),
    ];
    sandbox.write("nap.toml", &config.concat());
    let pending = sandbox.path(".local/state/nap/pending");

    // A request left by an earlier daemon is cleared, not answered.
    sandbox.write(".local/state/nap/pending/stale.json", "{}");
    let daemon = Daemon::start(sandbox.nap().args(["--config", "nap.toml", "daemon"]));
    // Each request is posted, then announced.
    eventually("the requests for confirmation and a notification", || {
        pending.join("yes.json").exists()
            && pending.join("no.json").exists()
            && sandbox.path(NOTIFIED).exists()
    });
    assert!(!pending.join("stale.json").exists());
    assert!(
        !sandbox.path(TOOL_RAN).exists(),
        "ran before anyone said yes"
    );

    let listed = run(sandbox.nap().args(["pending", "--json"]));
    assert_eq!(listed.code, Some(0), "stderr: {}", listed.stderr);
    let listed = json(&listed.stdout);
    let rules: Vec<&str> = listed["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|request| request["rule"].as_str().unwrap())
        .filter(|rule| *rule != "late")
        .collect();
    assert_eq!(rules.len(), 2, "{listed:#}");
    assert!(
        rules.contains(&"yes") && rules.contains(&"no"),
        "{listed:#}"
    );
    let yes = listed["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| request["rule"] == "yes")
        .unwrap();
    assert_eq!(yes["command"]["argv"], serde_json::json!(["tool", "yes"]));
    assert!(yes.get("answer").is_none());

    let text = run(sandbox.nap().arg("pending"));
    assert!(
        text.stdout.contains("rule `yes` asks to run, until ")
            && text
                .stdout
                .contains("answer with `nap confirm yes` or `nap skip yes`"),
        "{}",
        text.stdout
    );

    let confirmed = run(sandbox.nap().args(["confirm", "yes"]));
    assert_eq!(confirmed.code, Some(0), "stderr: {}", confirmed.stderr);
    assert_eq!(confirmed.stdout, "rule `yes` confirmed: it runs now\n");
    let skipped = run(sandbox.nap().args(["skip", "no"]));
    assert_eq!(skipped.code, Some(0), "stderr: {}", skipped.stderr);
    assert_eq!(
        skipped.stdout,
        "rule `no` skipped: it does not run this time\n"
    );

    eventually("all three firings to be recorded", || {
        sandbox.history_lines().len() == 3
    });
    let stopped = daemon.stop();
    assert_eq!(stopped.code, Some(0), "stderr: {}", stopped.stderr);

    let history = sandbox.history_lines();
    let result = |rule: &str| {
        history
            .iter()
            .find(|record| record["rule"] == rule)
            .map(|record| record["result"]["status"].clone())
    };
    assert_eq!(result("yes"), Some("success".into()));
    assert_eq!(result("no"), Some("declined".into()));
    assert_eq!(result("late"), Some("unanswered".into()));
    assert_eq!(fs::read_to_string(sandbox.path(TOOL_RAN)).unwrap(), "yes\n");
    for expected in [
        "rule `no` was not run: the answer was no",
        "rule `late` was not run: nobody answered within ",
    ] {
        assert!(
            stopped.stderr.contains(expected),
            "no {expected:?} in the log:\n{}",
            stopped.stderr
        );
    }
    assert_eq!(fs::read_dir(&pending).unwrap().count(), 0);

    let again = run(sandbox.nap().args(["confirm", "yes"]));
    assert_eq!(again.code, Some(1));
    assert_eq!(
        again.stderr,
        "error: rule `yes` is not waiting for an answer; `nap pending` shows those that are\n"
    );
    let nothing = run(sandbox.nap().arg("pending"));
    assert_eq!(nothing.stdout, "Nothing is waiting for an answer.\n");
}

#[test]
fn nap_run_does_not_ask_and_a_dry_run_says_the_scheduler_would() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "nap.toml",
        &rule(
            "careful",
            r#""manual""#,
            r#"{ exec = ["tool", "careful"], confirm = { within = "2h" } }"#,
        ),
    );

    let dry = run(sandbox.nap().args([
        "--config",
        "nap.toml",
        "run",
        "careful",
        "--dry-run",
        "--json",
    ]));
    assert_eq!(dry.code, Some(0), "stderr: {}", dry.stderr);
    assert_eq!(
        json(&dry.stdout)["confirm"],
        serde_json::json!({ "within_ms": 7_200_000 })
    );
    let dry = run(sandbox
        .nap()
        .args(["--config", "nap.toml", "run", "careful", "--dry-run"]));
    assert!(
        dry.stdout.contains(
            "the scheduler would ask first, and wait up to 2h for `nap confirm careful`; `nap run` does not ask"
        ),
        "{}",
        dry.stdout
    );

    let ran = run(sandbox
        .nap()
        .args(["--config", "nap.toml", "run", "careful"]));
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        fs::read_to_string(sandbox.path(TOOL_RAN)).unwrap(),
        "careful\n"
    );
    assert!(!sandbox.path(NOTIFIED).exists());

    let unknown = run(sandbox.nap().args(["skip", "../etc"]));
    assert_eq!(unknown.code, Some(1));
    assert_eq!(
        unknown.stderr,
        "error: rule `../etc` is not waiting for an answer: no rule can have that name\n"
    );
}

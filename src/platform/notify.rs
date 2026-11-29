//! Showing desktop notifications with the tool each system ships.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::engine::{EffectError, Notification, Notifier};

/// Shows notifications by running a system tool: `osascript` on macOS,
/// `notify-send` elsewhere.
///
/// The notification's text is always passed as separate arguments, never
/// spliced into a script or an option, so no text can be mistaken for code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolNotifier {
    tool: Tool,
    program: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Osascript,
    NotifySend,
}

impl ToolNotifier {
    /// The notifier for the system Nap was built for.
    pub fn system() -> Self {
        if cfg!(target_os = "macos") {
            Self::osascript()
        } else {
            Self::notify_send()
        }
    }

    /// Notifications through macOS's `osascript`.
    pub fn osascript() -> Self {
        Self {
            tool: Tool::Osascript,
            program: PathBuf::from("osascript"),
        }
    }

    /// Notifications through `notify-send`, from libnotify.
    pub fn notify_send() -> Self {
        Self {
            tool: Tool::NotifySend,
            program: PathBuf::from("notify-send"),
        }
    }

    /// Runs the tool from `program` instead of looking its name up on `PATH`.
    #[cfg(test)]
    #[must_use]
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }

    /// The tool this notifier runs: a name to look up on `PATH`, or a path.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The arguments the tool is run with to show `notification`.
    pub fn arguments(&self, notification: &Notification) -> Vec<OsString> {
        let Notification { title, body } = notification;
        let arguments: Vec<&str> = match self.tool {
            // The script reads the text from its arguments; `--` keeps text
            // that starts with a dash from being read as an option.
            Tool::Osascript => vec![
                "-e",
                "on run argv",
                "-e",
                "display notification (item 1 of argv) with title (item 2 of argv)",
                "-e",
                "end run",
                "--",
                body,
                title,
            ],
            Tool::NotifySend => vec!["--app-name=Nap", "--", title, body],
        };
        arguments.into_iter().map(OsString::from).collect()
    }
}

impl Notifier for ToolNotifier {
    fn notify(&mut self, notification: &Notification) -> Result<(), EffectError> {
        let tool = || self.program.display().to_string();
        let output = Command::new(&self.program)
            .args(self.arguments(notification))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|source| EffectError::NotifierUnavailable {
                tool: tool(),
                source,
            })?;
        if output.status.success() {
            return Ok(());
        }

        let said = String::from_utf8_lossy(&output.stderr);
        let detail = match said.trim() {
            "" => output.status.to_string(),
            said => said.to_owned(),
        };
        Err(EffectError::NotifierFailed {
            tool: tool(),
            detail,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use tempfile::TempDir;

    use super::*;

    fn notification() -> Notification {
        Notification {
            title: "Nap".into(),
            body: "-e \"quoted\" & $(not run)".into(),
        }
    }

    /// Writes a stand-in for the notification tool: a script that never shows
    /// anything.
    fn fake_tool(directory: &TempDir, script: &str) -> PathBuf {
        let path = directory.path().join("fake-notifier");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn osascript_gets_the_text_as_arguments_after_the_script() {
        let arguments = ToolNotifier::osascript().arguments(&notification());
        assert_eq!(
            arguments,
            [
                "-e",
                "on run argv",
                "-e",
                "display notification (item 1 of argv) with title (item 2 of argv)",
                "-e",
                "end run",
                "--",
                "-e \"quoted\" & $(not run)",
                "Nap",
            ]
        );
    }

    #[test]
    fn notify_send_gets_the_title_then_the_text() {
        let arguments = ToolNotifier::notify_send().arguments(&notification());
        assert_eq!(
            arguments,
            ["--app-name=Nap", "--", "Nap", "-e \"quoted\" & $(not run)"]
        );
    }

    #[test]
    fn each_tool_is_looked_up_by_name() {
        assert_eq!(ToolNotifier::osascript().program(), Path::new("osascript"));
        assert_eq!(
            ToolNotifier::notify_send().program(),
            Path::new("notify-send")
        );
    }

    #[test]
    fn runs_the_tool_with_those_arguments() {
        let directory = TempDir::new().unwrap();
        let seen = directory.path().join("seen");
        let script = format!(
            r#"for argument in "$@"; do printf '%s\n' "$argument"; done > "{}""#,
            seen.display()
        );
        let mut notifier = ToolNotifier::notify_send().with_program(fake_tool(&directory, &script));

        notifier.notify(&notification()).unwrap();
        assert_eq!(
            fs::read_to_string(seen).unwrap(),
            "--app-name=Nap\n--\nNap\n-e \"quoted\" & $(not run)\n"
        );
    }

    #[test]
    fn reports_what_a_failing_tool_said() {
        let directory = TempDir::new().unwrap();
        let program = fake_tool(&directory, "echo 'no notification daemon' >&2; exit 1");
        let mut notifier = ToolNotifier::notify_send().with_program(&program);
        let error = notifier.notify(&notification()).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "`{}` could not show the notification: no notification daemon",
                program.display()
            )
        );
    }

    #[test]
    fn reports_how_a_silent_failing_tool_exited() {
        let directory = TempDir::new().unwrap();
        let program = fake_tool(&directory, "exit 3");
        let mut notifier = ToolNotifier::osascript().with_program(&program);
        let error = notifier.notify(&notification()).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "`{}` could not show the notification: exit status: 3",
                program.display()
            )
        );
    }

    #[test]
    fn reports_a_tool_that_is_not_installed() {
        let mut notifier = ToolNotifier::notify_send().with_program("/nonexistent/nap/notify-send");
        let error = notifier.notify(&notification()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot run `/nonexistent/nap/notify-send` to show the notification"
        );
        assert!(matches!(error, EffectError::NotifierUnavailable { .. }));
    }
}

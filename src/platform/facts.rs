//! Reading facts about the machine.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::engine::{FactError, Facts};
use crate::manifest::{Bytes, PowerSource};

/// The machine's real facts.
///
/// Free space comes from `statvfs` on both systems. The power source comes
/// from `pmset` on macOS and from sysfs on Linux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemFacts {
    power: PowerProbe,
}

/// Where the power source is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PowerProbe {
    /// Run this program the way `pmset -g batt` is run.
    Pmset(PathBuf),
    /// Read this directory the way `/sys/class/power_supply` is read.
    Sysfs(PathBuf),
}

impl SystemFacts {
    /// The facts of the system Nap was built for.
    pub fn system() -> Self {
        if cfg!(target_os = "macos") {
            Self::pmset("pmset")
        } else {
            Self::sysfs("/sys/class/power_supply")
        }
    }

    /// Facts that read the power source by running `program` as `pmset`.
    pub fn pmset(program: impl Into<PathBuf>) -> Self {
        Self {
            power: PowerProbe::Pmset(program.into()),
        }
    }

    /// Facts that read the power source from a sysfs power-supply directory.
    pub fn sysfs(directory: impl Into<PathBuf>) -> Self {
        Self {
            power: PowerProbe::Sysfs(directory.into()),
        }
    }
}

impl Facts for SystemFacts {
    fn disk_free(&mut self, path: &Path) -> Result<Bytes, FactError> {
        let stats = rustix::fs::statvfs(path).map_err(|error| FactError {
            fact: format!("`disk-free` of `{}`", path.display()),
            detail: std::io::Error::from(error).to_string(),
        })?;
        // Blocks available to an unprivileged user, which is what a command
        // run by Nap could actually use.
        Ok(Bytes::new(stats.f_bavail.saturating_mul(stats.f_frsize)))
    }

    fn power(&mut self) -> Result<PowerSource, FactError> {
        let fail = |detail: String| FactError {
            fact: "`power`".to_owned(),
            detail,
        };
        match &self.power {
            PowerProbe::Pmset(program) => {
                let output = Command::new(program)
                    .args(["-g", "batt"])
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .map_err(|error| {
                        fail(format!("cannot run `{}`: {error}", program.display()))
                    })?;
                let said = String::from_utf8_lossy(&output.stdout);
                parse_pmset(&said).ok_or_else(|| {
                    let first = said.lines().next().unwrap_or_default();
                    fail(format!(
                        "`{} -g batt` did not name a power source: `{first}`",
                        program.display()
                    ))
                })
            }
            PowerProbe::Sysfs(directory) => Ok(read_sysfs(directory)),
        }
    }
}

/// Finds the power source in the output of `pmset -g batt`, whose first
/// line reads `Now drawing from 'AC Power'`.
fn parse_pmset(output: &str) -> Option<PowerSource> {
    let source = output.lines().next()?.split('\'').nth(1)?;
    match source {
        "AC Power" => Some(PowerSource::Ac),
        // A UPS is a battery as far as "should I start heavy work" goes.
        "Battery Power" | "UPS Power" => Some(PowerSource::Battery),
        _ => None,
    }
}

/// Works out the power source from a sysfs power-supply directory.
///
/// On battery means: no external supply is online, and the machine's own
/// battery is discharging. Anything else, including a desktop with no
/// battery or a directory that does not exist, counts as mains power.
fn read_sysfs(directory: &Path) -> PowerSource {
    let Ok(entries) = fs::read_dir(directory) else {
        return PowerSource::Ac;
    };
    let read = |supply: &Path, attribute: &str| {
        fs::read_to_string(supply.join(attribute))
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    };

    let mut discharging = false;
    for supply in entries.flatten().map(|entry| entry.path()) {
        match read(&supply, "type").as_str() {
            "Battery" => {
                // A battery with scope `Device` belongs to a peripheral,
                // such as a wireless mouse, not to the machine.
                discharging |=
                    read(&supply, "scope") != "Device" && read(&supply, "status") == "Discharging";
            }
            // `Mains`, `USB` and the like: something external.
            _ if read(&supply, "online") == "1" => return PowerSource::Ac,
            _ => {}
        }
    }
    if discharging {
        PowerSource::Battery
    } else {
        PowerSource::Ac
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn free_space_is_read_for_a_real_directory() {
        let directory = TempDir::new().unwrap();
        let free = SystemFacts::system().disk_free(directory.path()).unwrap();
        assert!(
            free.get() > 0,
            "a temporary directory's volume has no free space at all?"
        );
    }

    #[test]
    fn free_space_of_a_missing_path_is_an_error() {
        let error = SystemFacts::system()
            .disk_free(Path::new("/nonexistent/nap/volume"))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot read `disk-free` of `/nonexistent/nap/volume`: No such file or directory (os error 2)"
        );
    }

    #[test]
    fn pmset_output_names_the_power_source() {
        let ac = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true\n";
        let battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t75%; discharging; 2:57 remaining present: true\n";
        assert_eq!(parse_pmset(ac), Some(PowerSource::Ac));
        assert_eq!(parse_pmset(battery), Some(PowerSource::Battery));
        assert_eq!(
            parse_pmset("Now drawing from 'UPS Power'\n"),
            Some(PowerSource::Battery)
        );
        assert_eq!(parse_pmset("Now drawing from 'Fusion Power'\n"), None);
        assert_eq!(parse_pmset("pmset: something went wrong\n"), None);
        assert_eq!(parse_pmset(""), None);
    }

    /// A stand-in for `pmset` that prints `output`.
    fn fake_pmset(directory: &TempDir, output: &str) -> PathBuf {
        let path = directory.path().join("pmset");
        fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' \"{output}\"\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn power_is_read_by_running_pmset() {
        let directory = TempDir::new().unwrap();
        let program = fake_pmset(&directory, "Now drawing from 'Battery Power'");
        assert_eq!(
            SystemFacts::pmset(&program).power(),
            Ok(PowerSource::Battery)
        );

        let odd = fake_pmset(&directory, "No power sources here");
        let error = SystemFacts::pmset(&odd).power().unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "cannot read `power`: `{} -g batt` did not name a power source: `No power sources here`",
                odd.display()
            )
        );
    }

    #[test]
    fn a_missing_pmset_is_an_error() {
        let error = SystemFacts::pmset("/nonexistent/nap/pmset")
            .power()
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("cannot read `power`: cannot run `/nonexistent/nap/pmset`: "),
            "unexpected error: {error}"
        );
    }

    /// Lays out a fake sysfs power-supply directory.
    fn sysfs(supplies: &[(&str, &[(&str, &str)])]) -> TempDir {
        let directory = TempDir::new().unwrap();
        for (name, attributes) in supplies {
            let supply = directory.path().join(name);
            fs::create_dir(&supply).unwrap();
            for (attribute, value) in *attributes {
                fs::write(supply.join(attribute), format!("{value}\n")).unwrap();
            }
        }
        directory
    }

    fn power_of(supplies: &[(&str, &[(&str, &str)])]) -> PowerSource {
        let directory = sysfs(supplies);
        SystemFacts::sysfs(directory.path()).power().unwrap()
    }

    #[test]
    fn sysfs_a_laptop_unplugged_is_on_battery() {
        let supplies: &[(&str, &[(&str, &str)])] = &[
            ("AC", &[("type", "Mains"), ("online", "0")]),
            ("BAT0", &[("type", "Battery"), ("status", "Discharging")]),
        ];
        assert_eq!(power_of(supplies), PowerSource::Battery);
    }

    #[test]
    fn sysfs_a_laptop_plugged_in_is_on_mains() {
        let charging: &[(&str, &[(&str, &str)])] = &[
            ("AC", &[("type", "Mains"), ("online", "1")]),
            ("BAT0", &[("type", "Battery"), ("status", "Charging")]),
        ];
        assert_eq!(power_of(charging), PowerSource::Ac);

        // Charging over USB-C shows up as a USB supply, not as mains.
        let usb_c: &[(&str, &[(&str, &str)])] = &[
            ("ucsi-source-psy", &[("type", "USB"), ("online", "1")]),
            ("BAT0", &[("type", "Battery"), ("status", "Discharging")]),
        ];
        assert_eq!(power_of(usb_c), PowerSource::Ac);

        let full: &[(&str, &[(&str, &str)])] =
            &[("BAT0", &[("type", "Battery"), ("status", "Full")])];
        assert_eq!(power_of(full), PowerSource::Ac);
    }

    #[test]
    fn sysfs_a_desktop_is_on_mains() {
        assert_eq!(power_of(&[]), PowerSource::Ac);
        assert_eq!(
            SystemFacts::sysfs("/nonexistent/nap/power_supply").power(),
            Ok(PowerSource::Ac)
        );

        // The mouse's battery running down does not put the desktop on battery.
        let mouse: &[(&str, &[(&str, &str)])] = &[(
            "hidpp_battery_0",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
            ],
        )];
        assert_eq!(power_of(mouse), PowerSource::Ac);
    }
}

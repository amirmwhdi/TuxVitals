//! How this TuxVitals was installed, which decides what replaces it.

use crate::program;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where this TuxVitals came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// A file the user keeps where they like.
    AppImage(PathBuf),
    /// The user's own Flatpak installation, or the system's.
    Flatpak { system: bool },
    /// A package of the distribution's package manager.
    Package(Manager),
    /// Built from source, or in some other way: whoever put it there has to
    /// replace it.
    Other,
}

/// A package manager, by the program that installs a package file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Apt,
    Dnf,
    Zypper,
    Pacman,
}

impl Manager {
    /// The command that installs the package file named after it, over the
    /// version there is, without asking.
    pub fn install(self) -> &'static [&'static str] {
        match self {
            Self::Apt => &[
                "env",
                "DEBIAN_FRONTEND=noninteractive",
                "apt-get",
                "install",
                "-y",
            ],
            Self::Dnf => &["dnf", "install", "-y"],
            // The file's checksum was compared; it has no signature.
            Self::Zypper => &["zypper", "--non-interactive", "--no-gpg-checks", "install"],
            Self::Pacman => &["pacman", "-U", "--noconfirm"],
        }
    }
}

impl Installed {
    /// Find out. Asks the package managers: not for the main thread.
    pub fn detect() -> Self {
        if tuxvitals_core::in_flatpak() {
            let info = std::fs::read_to_string("/.flatpak-info").unwrap_or_default();
            return flatpak(&info);
        }
        if let Some(image) = program::appimage() {
            return Self::AppImage(image);
        }
        // An image-based system's packages are not replaced one by one.
        if Path::new("/run/ostree-booted").exists() {
            return Self::Other;
        }
        manager_of(&program::path(), &ask, &|program| {
            glib::find_program_in_path(program).is_some()
        })
        .map_or(Self::Other, Self::Package)
    }

    /// The file extension of the packages that replace this one; `None` when
    /// it cannot replace itself.
    pub fn extension(&self) -> Option<&'static str> {
        match self {
            Self::AppImage(_) => Some("AppImage"),
            Self::Flatpak { .. } => Some("flatpak"),
            Self::Package(Manager::Apt) => Some("deb"),
            Self::Package(Manager::Dnf | Manager::Zypper) => Some("rpm"),
            Self::Package(Manager::Pacman) => Some("pkg.tar.zst"),
            Self::Other => None,
        }
    }
}

/// Which Flatpak installation the app is in, from the sandbox's
/// `/.flatpak-info`. Others than the two usual ones are their
/// administrator's.
fn flatpak(info: &str) -> Installed {
    let app = info.lines().find_map(|l| l.strip_prefix("app-path="));
    match app {
        Some(path) if path.starts_with("/var/lib/flatpak/app/") => {
            Installed::Flatpak { system: true }
        }
        Some(path) if path.contains("/.local/share/flatpak/app/") => {
            Installed::Flatpak { system: false }
        }
        _ => Installed::Other,
    }
}

/// The package manager whose package `tuxvitals` holds `program`. `ask` runs
/// a command and gives what it prints, `has` tells whether a program is
/// installed.
fn manager_of(
    program: &Path,
    ask: &dyn Fn(&str, &[&str]) -> Option<String>,
    has: &dyn Fn(&str) -> bool,
) -> Option<Manager> {
    let program = program.to_str()?;
    // Another package's name (`tuxvitals-git`) is not replaced by ours.
    let owns = |answer: Option<String>| answer.as_deref().map(str::trim) == Some("tuxvitals");
    if owns(ask("pacman", &["-Qqo", program])) {
        return Some(Manager::Pacman);
    }
    if owns(ask("rpm", &["-qf", "--queryformat", "%{NAME}", program])) {
        let managers = [("dnf", Manager::Dnf), ("zypper", Manager::Zypper)];
        return managers
            .into_iter()
            .find(|(name, _)| has(name))
            .map(|(_, manager)| manager);
    }
    // "tuxvitals: /usr/bin/tuxvitals"
    let owner = ask("dpkg-query", &["-S", program])
        .and_then(|line| line.split_once(':').map(|(name, _)| name.to_owned()));
    (owns(owner) && has("apt-get")).then_some(Manager::Apt)
}

/// What a command prints when it succeeds.
fn ask(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flatpak_installation_from_the_sandbox() {
        let of = |path: &str| {
            flatpak(&format!(
                "[Application]\nname=x\n\n[Instance]\narch=x86_64\napp-path={path}\n"
            ))
        };
        let app = "app/io.github.amirmwhdi.TuxVitals/x86_64/master/abc/files";
        assert_eq!(
            of(&format!("/var/lib/flatpak/{app}")),
            Installed::Flatpak { system: true }
        );
        assert_eq!(
            of(&format!("/home/me/.local/share/flatpak/{app}")),
            Installed::Flatpak { system: false }
        );
        assert_eq!(of(&format!("/opt/flatpaks/{app}")), Installed::Other);
        assert_eq!(flatpak(""), Installed::Other);
    }

    #[test]
    fn the_package_manager_that_has_the_program() {
        let found = |manager: &'static str, answer: &'static str, installer: &'static str| {
            manager_of(
                Path::new("/usr/bin/tuxvitals"),
                &|program, _| (program == manager).then(|| answer.to_owned()),
                &|program| program == installer,
            )
        };
        let debian = "tuxvitals: /usr/bin/tuxvitals\n";
        assert_eq!(found("pacman", "tuxvitals\n", ""), Some(Manager::Pacman));
        assert_eq!(found("rpm", "tuxvitals", "dnf"), Some(Manager::Dnf));
        assert_eq!(found("rpm", "tuxvitals", "zypper"), Some(Manager::Zypper));
        assert_eq!(found("dpkg-query", debian, "apt-get"), Some(Manager::Apt));
        // Built from source into /usr; and somebody else's package.
        assert_eq!(found("none", "", "dnf"), None);
        assert_eq!(found("pacman", "tuxvitals-git\n", ""), None);
        assert_eq!(found("rpm", "tuxvitals", "microdnf"), None);
    }
}

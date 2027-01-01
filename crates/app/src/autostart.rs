//! Preferences > Start at Login: an XDG autostart entry
//! (`~/.config/autostart/<app id>.desktop`) that starts TuxVitals without
//! its window, to send alerts.
//!
//! The file is the setting: desktops let the user turn autostart entries off
//! or delete them, so its state is read from there and kept nowhere else.

use crate::config;
use gtk::glib;
use std::io;
use std::path::{Path, PathBuf};

/// The option the entry starts TuxVitals with.
pub const BACKGROUND_FLAG: &str = "--background";

/// The entry's place.
fn entry_path() -> PathBuf {
    glib::user_config_dir()
        .join("autostart")
        .join(format!("{}.desktop", config::APP_ID))
}

/// Whether this TuxVitals can add the entry. Inside Flatpak the folder is
/// out of reach, and the command would name a program the host does not have.
pub fn available() -> bool {
    !tuxvitals_core::in_flatpak()
}

pub fn enabled() -> bool {
    available() && is_on(&entry_path())
}

/// Whether the entry at `path` is there and not turned off, as the
/// autostart specification and GNOME's own key say it.
fn is_on(path: &Path) -> bool {
    let file = glib::KeyFile::new();
    if file.load_from_file(path, glib::KeyFileFlags::NONE).is_err() {
        return false;
    }
    let flag = |key: &str, default: bool| file.boolean("Desktop Entry", key).unwrap_or(default);
    !flag("Hidden", false) && flag("X-GNOME-Autostart-enabled", true)
}

pub fn set_enabled(on: bool) -> io::Result<()> {
    write(&entry_path(), on, &program())
}

fn write(path: &Path, on: bool, program: &str) -> io::Result<()> {
    if !on {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, entry(program))
}

/// The program to start.
fn program() -> String {
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    program_of(
        variable("APPIMAGE"),
        variable("APPDIR").and_then(|dir| dir.canonicalize().ok()),
        std::env::current_exe().ok(),
        &|path| path.exists(),
    )
}

/// The AppImage file itself when `exe` runs from its folder `appdir` (a copy
/// mounted for this run only), or `exe`. The two variables alone say nothing:
/// a terminal that is an AppImage hands its own to all it starts.
fn program_of(
    appimage: Option<PathBuf>,
    appdir: Option<PathBuf>,
    exe: Option<PathBuf>,
    exists: &dyn Fn(&Path) -> bool,
) -> String {
    let Some(exe) = exe else {
        return String::from("tuxvitals");
    };
    let inside = appdir.is_some_and(|dir| exe.starts_with(dir));
    if let Some(image) = appimage.filter(|_| inside) {
        return image.to_string_lossy().into_owned();
    }
    let path = exe.to_string_lossy();
    // The kernel says so when a package replaced the program since it
    // started: the new one is in the same place.
    match path.strip_suffix(" (deleted)").filter(|_| !exists(&exe)) {
        Some(replaced) if exists(Path::new(replaced)) => replaced.to_owned(),
        Some(_) => String::from("tuxvitals"),
        None => path.into_owned(),
    }
}

fn entry(program: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=TuxVitals\n\
         Comment=Watch this computer in the background and send alerts\n\
         Exec={} {BACKGROUND_FLAG}\nIcon={}\nTerminal=false\n",
        quote(program),
        config::APP_ID
    )
}

/// One argument of an `Exec` line, quoted as the desktop entry
/// specification asks: the quoting rules, then those of a string value,
/// which take each backslash away once.
fn quote(arg: &str) -> String {
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' => {
                out.push_str("\\\\");
                out.push(c);
            }
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_is_the_setting() {
        let dir = std::env::temp_dir().join(format!("tuxvitals-autostart-{}", std::process::id()));
        let path = dir.join("autostart").join("x.desktop");
        assert!(!is_on(&path));
        write(&path, true, "/opt/My Apps/tuxvitals").unwrap();
        assert!(is_on(&path));
        let file = glib::KeyFile::new();
        file.load_from_file(&path, glib::KeyFileFlags::NONE)
            .unwrap();
        let exec = file.string("Desktop Entry", "Exec").unwrap();
        assert_eq!(exec, "\"/opt/My Apps/tuxvitals\" --background");
        // Turned off by the desktop's own settings.
        for off in ["Hidden=true", "X-GNOME-Autostart-enabled=false"] {
            std::fs::write(&path, format!("{}{off}\n", entry("tuxvitals"))).unwrap();
            assert!(!is_on(&path), "{off}");
        }
        write(&path, false, "").unwrap();
        assert!(!path.exists());
        write(&path, false, "").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_program_that_starts_is_this_one() {
        let path = |p: &str| Some(PathBuf::from(p));
        let installed = |p: &Path| p == Path::new("/usr/bin/tuxvitals");
        let exe = path("/usr/bin/tuxvitals");
        assert_eq!(
            program_of(None, None, exe.clone(), &installed),
            "/usr/bin/tuxvitals"
        );
        // Started from a terminal that is an AppImage.
        let (image, dir) = (path("/home/me/term.AppImage"), path("/tmp/.mount_term"));
        assert_eq!(
            program_of(image, dir, exe, &installed),
            "/usr/bin/tuxvitals"
        );
        // This one is.
        assert_eq!(
            program_of(
                path("/home/me/TuxVitals.AppImage"),
                path("/tmp/.mount_tux"),
                path("/tmp/.mount_tux/usr/bin/tuxvitals"),
                &|_| true
            ),
            "/home/me/TuxVitals.AppImage"
        );
        // Upgraded while it runs; and removed.
        let replaced = path("/usr/bin/tuxvitals (deleted)");
        assert_eq!(
            program_of(None, None, replaced.clone(), &installed),
            "/usr/bin/tuxvitals"
        );
        assert_eq!(program_of(None, None, replaced, &|_| false), "tuxvitals");
    }

    #[test]
    fn odd_paths_are_quoted() {
        // What GLib reads back from the file, before the shell-like rules.
        let read = |arg: &str| {
            let file = glib::KeyFile::new();
            file.load_from_data(&entry(arg), glib::KeyFileFlags::NONE)
                .unwrap();
            file.string("Desktop Entry", "Exec").unwrap().to_string()
        };
        assert_eq!(read("/a/50%"), "\"/a/50%%\" --background");
        assert_eq!(read("/a/$b"), "\"/a/\\$b\" --background");
        assert_eq!(read("/a\\b"), "\"/a\\\\b\" --background");
    }
}

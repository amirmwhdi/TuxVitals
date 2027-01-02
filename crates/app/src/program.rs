//! Which file starts this TuxVitals: for Start at Login, for updates, and to
//! start it again after one.

use std::path::{Path, PathBuf};

/// The program to start.
pub fn path() -> PathBuf {
    appimage().unwrap_or_else(|| installed(std::env::current_exe().ok(), &|path| path.exists()))
}

/// The AppImage this runs from, if it does.
pub fn appimage() -> Option<PathBuf> {
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    image_of(
        variable("APPIMAGE")?,
        &variable("APPDIR")?.canonicalize().ok()?,
        &std::env::current_exe().ok()?,
    )
}

/// The AppImage file `image` when `exe` runs from its folder `appdir` (a copy
/// mounted for this run only). The two variables alone say nothing: a terminal
/// that is an AppImage hands its own to all it starts.
fn image_of(image: PathBuf, appdir: &Path, exe: &Path) -> Option<PathBuf> {
    exe.starts_with(appdir).then_some(image)
}

/// The program `exe`, where it is now.
fn installed(exe: Option<PathBuf>, exists: &dyn Fn(&Path) -> bool) -> PathBuf {
    let Some(exe) = exe else {
        return PathBuf::from("tuxvitals");
    };
    if exists(&exe) {
        return exe;
    }
    // The kernel says so when a package replaced the program since it
    // started: the new one is in the same place.
    match exe.to_string_lossy().strip_suffix(" (deleted)") {
        Some(replaced) if exists(Path::new(replaced)) => PathBuf::from(replaced),
        _ => PathBuf::from("tuxvitals"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_that_starts_is_this_one() {
        let there = |p: &Path| p == Path::new("/usr/bin/tuxvitals");
        let of = |exe: &str| installed(Some(exe.into()), &there);
        assert_eq!(of("/usr/bin/tuxvitals"), Path::new("/usr/bin/tuxvitals"));
        // Upgraded while it runs; and removed.
        let replaced = "/usr/bin/tuxvitals (deleted)";
        assert_eq!(of(replaced), Path::new("/usr/bin/tuxvitals"));
        let gone = installed(Some(replaced.into()), &|_| false);
        assert_eq!(gone, Path::new("tuxvitals"));
    }

    #[test]
    fn an_appimage_is_only_the_one_this_runs_from() {
        let image = PathBuf::from("/home/me/TuxVitals.AppImage");
        let dir = Path::new("/tmp/.mount_tux");
        let inside = Path::new("/tmp/.mount_tux/usr/bin/tuxvitals");
        assert_eq!(image_of(image.clone(), dir, inside), Some(image.clone()));
        // Started from a terminal that is an AppImage.
        assert_eq!(image_of(image, dir, Path::new("/usr/bin/tuxvitals")), None);
    }
}

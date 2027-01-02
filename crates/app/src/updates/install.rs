//! Fetching a package and putting it in the place of this TuxVitals.
//!
//! `curl` fetches, over HTTPS only. A package is installed only when its
//! SHA-256 is the one the release lists. An AppImage takes the old one's
//! place in its folder; a Flatpak goes through `flatpak` on the host; every
//! other package through its package manager, as root.

use super::installed::{Installed, Manager};
use super::release::{Package, Release, Version, NEWEST};
use crate::pkexec::{self, Outcome};
use crate::{autostart, config};
use gtk::{gio, glib};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The list of a release's packages is a page of text, and the packages are a
/// few megabytes: anything much larger is something else.
const LARGEST_LIST: u32 = 64 * 1024;
const LARGEST_PACKAGE: u32 = 64 * 1024 * 1024;

/// The newest release. Waits for GitHub's answer: not for the main thread.
pub fn newest() -> Result<Release, String> {
    let output = curl(NEWEST, 30, LARGEST_LIST)
        .output()
        .map_err(|e| no_curl(&e))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        return Err(pkexec::with_reason("Could not ask GitHub", &why));
    }
    Release::parse(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| String::from("GitHub's answer is not a list of packages"))
}

/// `curl` for `url`, in at most `seconds`: HTTPS only, also after a
/// redirect, and without the user's `.curlrc`, which could turn off the
/// check of the server's certificate.
fn curl(url: &str, seconds: u32, largest: u32) -> Command {
    let mut curl = Command::new("curl");
    curl.arg("--disable")
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--tlsv1.2", "--location", "--max-redirs", "5", "--fail"])
        .args(["--silent", "--show-error", "--connect-timeout", "15"])
        .args(["--max-time", &seconds.to_string()])
        .args(["--max-filesize", &largest.to_string()])
        .stdin(Stdio::null());
    curl.arg("--url").arg(url);
    curl
}

fn no_curl(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => String::from("curl is needed to look for updates: install it"),
        _ => format!("Could not run curl: {error}"),
    }
}

/// Where packages wait for their package manager. The same path inside and
/// outside a Flatpak's sandbox.
fn waiting_room() -> PathBuf {
    glib::user_cache_dir().join("tuxvitals").join("updates")
}

/// A file being fetched. It goes when this is dropped, unless it was moved
/// away.
struct Download {
    file: PathBuf,
}

impl Download {
    /// An empty file that only this user can read, in the place of one that
    /// an interrupted update left there.
    fn new(file: PathBuf) -> io::Result<Self> {
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        match fs::remove_file(&file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)?;
        Ok(Self { file })
    }

    /// Fetch `package` into the file, and compare its checksum.
    fn fetch(&self, package: &Package) -> Result<(), String> {
        let output = curl(&package.url(), 900, LARGEST_PACKAGE)
            .arg("--output")
            .arg(&self.file)
            .output()
            .map_err(|e| no_curl(&e))?;
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr);
            return Err(pkexec::with_reason("Could not download the update", &why));
        }
        match sha256(&self.file) {
            Ok(sum) if sum == package.sha256 => Ok(()),
            Ok(_) => Err(String::from(
                "The downloaded file is damaged or not the one that was released: it was not installed",
            )),
            Err(e) => Err(format!("Could not read the downloaded file: {e}")),
        }
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
    }
}

fn sha256(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut sum = glib::Checksum::new(glib::ChecksumType::Sha256)
        .ok_or_else(|| io::Error::other("no SHA-256"))?;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            n => sum.update(&buffer[..n]),
        }
    }
    sum.string().ok_or_else(|| io::Error::other("no SHA-256"))
}

/// Download `package` and install it over what is `installed`; `fetched` is
/// called in between. Gives the command that starts the new version.
pub async fn install(
    package: Package,
    installed: Installed,
    fetched: impl Fn(),
) -> Result<Vec<OsString>, Outcome> {
    let file = match &installed {
        // Next to the old one: moved into place, it is there whole or not at
        // all.
        Installed::AppImage(image) => image.with_file_name(format!(".{}.part", package.name)),
        _ => waiting_room().join(&package.name),
    };
    let wanted = package.clone();
    let download = gio::spawn_blocking(move || {
        let download =
            Download::new(file).map_err(|e| format!("Could not save the update: {e}"))?;
        download.fetch(&wanted)?;
        Ok::<_, String>(download)
    })
    .await
    .unwrap_or_else(|_| Err(String::from("Could not download the update")))
    .map_err(Outcome::Failed)?;
    fetched();

    match installed {
        Installed::AppImage(image) => {
            let image = replace_image(&image, &download.file, package.version).map_err(|e| {
                Outcome::Failed(format!("Could not replace {}: {e}", image.display()))
            })?;
            if let Err(error) = autostart::follow(&image) {
                tracing::warn!(%error, "Start at Login still starts the old file");
            }
            Ok(vec![image.into_os_string()])
        }
        Installed::Flatpak { system } => install_flatpak(&download.file, system).await,
        Installed::Package(manager) => {
            let started = crate::program::path().into_os_string();
            match install_package(manager, &download.file, &package).await {
                Outcome::Done => Ok(vec![started]),
                other => Err(other),
            }
        }
        Installed::Other => Err(Outcome::Failed(String::from(
            "This TuxVitals cannot replace itself",
        ))),
    }
}

/// Put the AppImage `new` in the place of `old`: the same folder, the same
/// permissions, and the same name, with the `version` in it brought up to
/// date. The old file is gone afterwards. Gives the new one's path.
fn replace_image(old: &Path, new: &Path, version: Version) -> io::Result<PathBuf> {
    let old = old.canonicalize()?;
    let name = old.file_name().unwrap_or_default().to_string_lossy();
    let renamed = old.with_file_name(name.replace(config::VERSION, &version.to_string()));
    // Somebody else's file is not overwritten.
    let target = if renamed.exists() { &old } else { &renamed };
    fs::set_permissions(new, fs::metadata(&old)?.permissions())?;
    fs::File::open(new)?.sync_all()?;
    fs::rename(new, target)?;
    if *target != old {
        // What runs now keeps the file open until it ends.
        fs::remove_file(&old)?;
    }
    Ok(target.clone())
}

/// Have the host's `flatpak` install the bundle over the version there is.
/// It asks for a password itself when the system's installation needs one.
async fn install_flatpak(file: &Path, system: bool) -> Result<Vec<OsString>, Outcome> {
    let scope = if system { "--system" } else { "--user" };
    let command = [
        "flatpak-spawn",
        "--host",
        "flatpak",
        "install",
        scope,
        "--noninteractive",
        "--bundle",
    ];
    let mut argv: Vec<&OsStr> = command.iter().map(OsStr::new).collect();
    argv.push(file.as_os_str());
    let problem = "Could not install the update";
    match pkexec::finish(&argv).await {
        // The sandbox ends with this TuxVitals: the host starts the new one.
        Ok((Some(0), _)) => Ok([
            "flatpak-spawn",
            "--host",
            "sh",
            "-c",
            "flatpak run \"$1\" >/dev/null 2>&1 &",
            "sh",
            config::APP_ID,
        ]
        .map(OsString::from)
        .to_vec()),
        Ok((_, stderr)) => Err(Outcome::Failed(pkexec::with_reason(problem, &stderr))),
        Err(e) => Err(Outcome::Failed(format!("{problem}: {e}"))),
    }
}

/// Run as root with the package file, its checksum, its name and the install
/// command. The file lies in the user's folder, where any program of theirs
/// could change it while the password is typed: root takes a copy, compares
/// that one, and installs it.
const AS_ROOT: &str = r#"set -eu
file=$1 sum=$2 name=$3
shift 3
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cp -- "$file" "$dir/$name"
if ! echo "$sum  $dir/$name" | sha256sum --check --status; then
  echo "the file was changed after it was downloaded" >&2
  exit 1
fi
"$@" "$dir/$name" >/dev/null"#;

async fn install_package(manager: Manager, file: &Path, package: &Package) -> Outcome {
    let command = root_command(file, package, manager.install());
    let command: Vec<&OsStr> = command.iter().map(OsString::as_os_str).collect();
    pkexec::run(&command, "Could not install the update").await
}

fn root_command(file: &Path, package: &Package, install: &[&str]) -> Vec<OsString> {
    let mut command: Vec<OsString> = ["/bin/sh", "-c", AS_ROOT, "sh"].map(OsString::from).into();
    command.extend([
        file.into(),
        OsString::from(&package.sha256),
        OsString::from(&package.name),
    ]);
    command.extend(install.iter().map(OsString::from));
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A new folder for one test.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tuxvitals-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let entries = fs::read_dir(dir).unwrap().flatten();
        let mut names: Vec<_> = entries
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn an_appimage_takes_the_old_ones_place() {
        let dir = folder("image");
        let version = Version::parse("99.0.0").unwrap();
        let put = |name: &str, text: &str| {
            let path = dir.join(name);
            fs::write(&path, text).unwrap();
            path
        };
        let old = put(
            &format!("tuxvitals-{}-x86_64.AppImage", config::VERSION),
            "old",
        );
        fs::set_permissions(&old, fs::Permissions::from_mode(0o750)).unwrap();
        let new = replace_image(&old, &put(".part", "new"), version).unwrap();
        assert_eq!(names(&dir), ["tuxvitals-99.0.0-x86_64.AppImage"]);
        assert_eq!(fs::read_to_string(&new).unwrap(), "new");
        let mode = fs::metadata(&new).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o750);

        // A name the user gave it stays.
        fs::remove_file(&new).unwrap();
        let own = put("TuxVitals.AppImage", "old");
        let new = replace_image(&own, &put(".part", "new"), version).unwrap();
        assert_eq!(new, own.canonicalize().unwrap());
        assert_eq!(names(&dir), ["TuxVitals.AppImage"]);
        assert_eq!(fs::read_to_string(&new).unwrap(), "new");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_download_leaves_nothing_behind() {
        let dir = folder("download");
        let file = dir.join("cache").join("package");
        let download = Download::new(file.clone()).unwrap();
        fs::write(&file, "half of it").unwrap();
        // As after a crash: the next one starts afresh.
        std::mem::forget(download);
        let download = Download::new(file.clone()).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"");
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        drop(download);
        assert!(names(&dir.join("cache")).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_https_is_fetched() {
        let output = match curl("http://localhost/", 5, 100).output() {
            Ok(output) => output,
            Err(e) => {
                let skips = std::env::var_os("TUXVITALS_NO_SKIPS").is_none();
                assert!(skips, "no curl: {e}");
                return eprintln!("no curl: {e}");
            }
        };
        // 1: a protocol that is not allowed. Nothing was asked.
        assert_eq!(output.status.code(), Some(1));
    }

    #[test]
    fn root_installs_only_the_file_that_was_released() {
        let dir = folder("root");
        let file = dir.join("a package");
        fs::write(&file, "released").unwrap();
        let package = Package {
            version: Version::parse("99.0.0").unwrap(),
            name: "tuxvitals-99.0.0-x86_64.deb".into(),
            sha256: sha256(&file).unwrap(),
        };
        // The same script, with a command that only takes a copy.
        let out = dir.join("installed");
        let run = || {
            let out = out.to_str().unwrap();
            let command = root_command(&file, &package, &["cp", "-t", out]);
            Command::new(&command[0])
                .args(&command[1..])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        fs::create_dir(&out).unwrap();
        assert!(run());
        let installed = out.join(&package.name);
        assert_eq!(fs::read_to_string(&installed).unwrap(), "released");
        // Changed while the password was typed.
        fs::remove_file(&installed).unwrap();
        fs::write(&file, "something else").unwrap();
        assert!(!run());
        assert!(names(&out).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }
}

//! What GitHub has: the newest release's version and packages, all from the
//! one small file that lists them with their checksums (`SHA256SUMS`, which
//! the Release workflow makes).

use std::fmt;

/// The newest release that is not a pre-release.
pub const NEWEST: &str =
    "https://github.com/amirmwhdi/TuxVitals/releases/latest/download/SHA256SUMS";

/// A version as releases have them: `0.8.1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    /// Three numbers and nothing else.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| part.parse().ok()).flatten()
        });
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    /// This TuxVitals's own.
    pub fn own() -> Option<Self> {
        Self::parse(crate::config::VERSION)
    }

    /// Its page on GitHub, with what changed.
    pub fn page(self) -> String {
        format!("https://github.com/amirmwhdi/TuxVitals/releases/tag/v{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// One package of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub version: Version,
    /// Its file's name.
    pub name: String,
    /// What the file must be, in hexadecimal digits.
    pub sha256: String,
}

impl Package {
    pub fn url(&self) -> String {
        format!(
            "https://github.com/amirmwhdi/TuxVitals/releases/download/v{}/{}",
            self.version, self.name
        )
    }
}

/// The version and packages of a release, from its `SHA256SUMS`.
#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    packages: Vec<Package>,
}

impl Release {
    /// Lines of `<sha256>  tuxvitals-<version>-<architecture>.<format>`, all
    /// of one version. `None` for anything else: a page that asks to sign in
    /// to a Wi-Fi network, say.
    pub fn parse(sums: &str) -> Option<Self> {
        let packages: Vec<Package> = sums.lines().map(package).collect::<Option<_>>()?;
        let version = packages.first()?.version;
        let one = packages.iter().all(|p| p.version == version);
        one.then_some(Self { version, packages })
    }

    /// The package for this `architecture` with this file `extension`.
    pub fn package(&self, architecture: &str, extension: &str) -> Option<&Package> {
        let name = format!("tuxvitals-{}-{architecture}.{extension}", self.version);
        self.packages.iter().find(|p| p.name == name)
    }
}

fn package(line: &str) -> Option<Package> {
    let (sha256, name) = line.split_once("  ")?;
    let is_sha256 = sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit());
    let (version, _) = name.strip_prefix("tuxvitals-")?.split_once('-')?;
    is_sha256.then_some(Package {
        version: Version::parse(version)?,
        name: name.to_owned(),
        sha256: sha256.to_ascii_lowercase(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_their_numbers() {
        let version = |text| Version::parse(text).unwrap();
        assert!(version("0.10.0") > version("0.9.9"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert_eq!(version("0.8.1").to_string(), "0.8.1");
        for odd in [
            "", "1", "1.2", "1.2.3.4", "1.2.x", "v1.2.3", "1.2.-3", "1.2.+3", "1..3",
        ] {
            assert_eq!(Version::parse(odd), None, "{odd}");
        }
        assert!(Version::own().is_some());
    }

    #[test]
    fn the_package_for_this_computer() {
        let (a, b) = ("a".repeat(64), "B".repeat(64));
        let sums =
            format!("{a}  tuxvitals-0.9.0-aarch64.deb\n{b}  tuxvitals-0.9.0-x86_64.pkg.tar.zst\n");
        let release = Release::parse(&sums).unwrap();
        assert_eq!(release.version.to_string(), "0.9.0");
        let found = release.package("x86_64", "pkg.tar.zst").unwrap();
        assert_eq!(found.sha256, "b".repeat(64));
        assert_eq!(
            found.url(),
            "https://github.com/amirmwhdi/TuxVitals/releases/download/v0.9.0/\
             tuxvitals-0.9.0-x86_64.pkg.tar.zst"
        );
        assert_eq!(release.package("aarch64", "pkg.tar.zst"), None);
        assert_eq!(release.package("x86_64", "deb"), None);
    }

    #[test]
    fn anything_else_is_no_release() {
        let sum = "a".repeat(64);
        for text in [
            String::new(),
            "<!DOCTYPE html>\n<title>Sign in</title>".to_owned(),
            format!("{sum}  other-0.9.0-x86_64.deb"),
            format!("{}  tuxvitals-0.9.0-x86_64.deb", &sum[1..]),
            format!("{sum}  tuxvitals-0.9.0-x86_64.deb\n{sum}  tuxvitals-0.9.1-x86_64.rpm"),
        ] {
            assert_eq!(Release::parse(&text), None, "{text}");
        }
    }
}

//! Running a command as root: `pkexec` has polkit ask for an administrator's
//! password.

use gtk::{gio, glib};
use std::ffi::OsStr;

/// What came of it.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The user closed the password dialog: nothing to say.
    Cancelled,
    /// With a message for the user.
    Failed(String),
}

/// Run `command` as root. `problem`: what to say when it fails ("Could not
/// restart the system service"); its own words are added.
pub async fn run(command: &[&OsStr], problem: &str) -> Outcome {
    let Some(pkexec) = glib::find_program_in_path("pkexec") else {
        return Outcome::Failed(format!("{problem}: pkexec was not found, install polkit"));
    };
    let mut argv = vec![pkexec.as_os_str()];
    argv.extend(command);
    let (code, stderr) = match finish(&argv).await {
        Ok(ended) => ended,
        Err(e) => return Outcome::Failed(format!("{problem}: {e}")),
    };
    let outcome = outcome(problem, code, &stderr);
    if let Outcome::Failed(_) = outcome {
        tracing::warn!(?code, stderr, "{problem}");
    }
    outcome
}

/// Run a command to its end: its exit status (none after a signal) and what
/// it wrote as errors.
pub async fn finish(argv: &[&OsStr]) -> Result<(Option<i32>, String), glib::Error> {
    let flags = gio::SubprocessFlags::STDERR_PIPE | gio::SubprocessFlags::STDOUT_SILENCE;
    let process = gio::Subprocess::newv(argv, flags)?;
    let (_, stderr) = process.communicate_future(None).await?;
    let code = process.has_exited().then(|| process.exit_status());
    let stderr = stderr.map_or_else(String::new, |text| {
        String::from_utf8_lossy(&text).trim().to_owned()
    });
    Ok((code, stderr))
}

/// What pkexec's exit status (pkexec(1)) and error text mean.
fn outcome(problem: &str, code: Option<i32>, stderr: &str) -> Outcome {
    match code {
        Some(0) => Outcome::Done,
        Some(126) => Outcome::Cancelled,
        // Not authorized, or nobody to ask: a desktop without a polkit
        // agent shows no password dialog at all.
        Some(127) => Outcome::Failed(String::from(
            "Not authorized. If no password dialog appeared, this desktop runs no polkit \
             authentication agent",
        )),
        _ => Outcome::Failed(with_reason(problem, stderr)),
    }
}

/// `problem`, and the last thing the command said: what it ended with.
pub fn with_reason(problem: &str, stderr: &str) -> String {
    match stderr.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(reason) => format!("{problem}: {}", reason.trim()),
        None => problem.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_closed_password_dialog_goes_without_a_word() {
        let of = |code, stderr| outcome("Could not enable it", code, stderr);
        assert_eq!(of(Some(0), ""), Outcome::Done);
        assert_eq!(of(Some(126), "x"), Outcome::Cancelled);
        let text = |code, stderr| match of(code, stderr) {
            Outcome::Failed(text) => text,
            other => panic!("{other:?}"),
        };
        assert!(text(Some(127), "").contains("polkit"));
        assert_eq!(text(Some(1), ""), "Could not enable it");
        assert_eq!(
            text(Some(5), "a warning\nUnit not found\n"),
            "Could not enable it: Unit not found"
        );
        assert!(!text(None, "").is_empty());
    }
}

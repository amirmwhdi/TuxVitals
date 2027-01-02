//! Preferences > Administrator Access: turns the system service
//! (`tuxvitals-daemon`, see `tuxvitals_core::helper`) on and off.
//!
//! Turning it on runs `pkexec systemctl enable --now tuxvitals-daemon.service`:
//! polkit asks for an administrator's password once, and systemd starts the
//! service now and with every boot. The collectors connect to it by
//! themselves within a few seconds, so nothing restarts.

use crate::pkexec::{self, Outcome};
use crate::toast;
use adw::prelude::*;
use gtk::{gio, glib};
use std::ffi::OsStr;
use std::time::{Duration, Instant};
use tuxvitals_core::helper::{self, Availability};

/// How long a started service may take to open its socket.
const SETTLE: Duration = Duration::from_secs(3);

/// Show the service's state in `row` and let `button` change it.
pub fn attach(
    dialog: &impl IsA<adw::PreferencesDialog>,
    row: &adw::ActionRow,
    button: &gtk::Button,
) {
    // Until the service has answered.
    button.set_sensitive(false);
    glib::spawn_future_local(glib::clone!(
        #[weak]
        row,
        #[weak]
        button,
        async move { show(&row, &button, availability().await) }
    ));
    button.connect_clicked(glib::clone!(
        #[weak(rename_to = dialog)]
        dialog.upcast_ref::<adw::PreferencesDialog>(),
        #[weak]
        row,
        move |button| {
            button.set_sensitive(false);
            glib::spawn_future_local(glib::clone!(
                #[weak]
                dialog,
                #[weak]
                row,
                #[weak]
                button,
                async move { change(&dialog, &row, &button).await }
            ));
        }
    ));
}

/// The service's state. Asking it waits for its answer, up to a second when
/// it is stuck: not on the main thread.
async fn availability() -> Availability {
    gio::spawn_blocking(helper::availability)
        .await
        .unwrap_or(Availability::NotInstalled)
}

/// Turn the service on, off, or restart it, whichever its state calls for.
async fn change(dialog: &adw::PreferencesDialog, row: &adw::ActionRow, button: &gtk::Button) {
    let before = availability().await;
    let verb = match before {
        Availability::Stopped => "enable",
        Availability::Outdated => "restart",
        Availability::Running | Availability::Denied => "disable",
        other => return show(row, button, other),
    };
    row.set_subtitle("Waiting for an administrator's password…");
    let outcome = systemctl(verb).await;
    if let Outcome::Failed(message) = &outcome {
        dialog.add_toast(toast::plain(message));
    }
    let mut now = availability().await;
    if matches!(outcome, Outcome::Done) {
        // The service takes a moment to open its socket.
        let started = Instant::now();
        while now == before && started.elapsed() < SETTLE {
            glib::timeout_future(Duration::from_millis(200)).await;
            now = availability().await;
        }
    }
    show(row, button, now);
}

/// `systemctl <verb> --now tuxvitals-daemon.service` as root (`restart`
/// without `--now`).
async fn systemctl(verb: &str) -> Outcome {
    let Some(systemctl) = glib::find_program_in_path("systemctl") else {
        return Outcome::Failed(String::from(
            "systemctl was not found: this system does not use systemd",
        ));
    };
    let mut command = vec![systemctl.as_os_str(), OsStr::new(verb)];
    if verb != "restart" {
        command.push(OsStr::new("--now"));
    }
    command.push(OsStr::new(helper::UNIT));
    pkexec::run(&command, &format!("Could not {verb} the system service")).await
}

fn show(row: &adw::ActionRow, button: &gtk::Button, state: Availability) {
    let (subtitle, label, sensitive) = match state {
        Availability::Root => (
            "Not needed: TuxVitals runs as root and reads everything already",
            None,
            false,
        ),
        Availability::Sandboxed => (
            "Not available in the Flatpak: the sandbox cannot reach a system service. \
             TuxVitals from your distribution's package (deb, rpm or Arch) has it.",
            None,
            false,
        ),
        Availability::NotInstalled => (
            "Not installed: the service comes with the deb, rpm and Arch packages, \
             not with the AppImage",
            None,
            false,
        ),
        Availability::NoSystemd => (
            "Not available: the service runs under systemd, which this system does not use",
            None,
            false,
        ),
        Availability::Outdated => (
            "On, but from another version of TuxVitals: restart it to use it",
            Some("Restart"),
            true,
        ),
        Availability::Stopped => (
            "Off: other users' processes and the processor's power are not shown",
            Some("Turn On"),
            true,
        ),
        Availability::Running => (
            "On: every user's processes and the processor's power are shown",
            Some("Turn Off"),
            true,
        ),
        Availability::Denied => (
            "On, but your account is not an administrator (in the wheel or sudo group), \
             so the service does not answer it",
            Some("Turn Off"),
            true,
        ),
    };
    row.set_subtitle(subtitle);
    row.set_sensitive(sensitive);
    button.set_visible(label.is_some());
    button.set_sensitive(sensitive);
    if let Some(label) = label {
        button.set_label(label);
    }
    if matches!(label, Some("Turn On" | "Restart")) {
        button.add_css_class("suggested-action");
    } else {
        button.remove_css_class("suggested-action");
    }
}

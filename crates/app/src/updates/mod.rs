//! Updates: whether GitHub has a newer release, and installing it in the
//! place of this one, whichever kind of package this is.
//!
//! TuxVitals looks when it starts and once a day, unless that is turned off in
//! Preferences, and when asked from the menu. What it finds shows in a banner
//! above the page; nothing is downloaded before the user says so.
//!
//! - `release`: what GitHub has: a version, packages and their checksums;
//! - `installed`: how this TuxVitals was installed, and so what replaces it;
//! - `install`: downloading the package, checking it and putting it in place.

mod install;
mod installed;
mod release;

use crate::pkexec::Outcome;
use crate::settings::AppSettings;
use crate::window::Window;
use crate::{format, toast};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use installed::Installed;
use release::{Package, Version};
use std::cell::{OnceCell, RefCell};
use std::ffi::OsString;
use std::rc::Rc;
use std::time::Duration;

/// After the start, the first readings and the window come first.
const FIRST_LOOK: Duration = Duration::from_secs(5);
/// How often to look again, and how soon after GitHub could not be asked.
const LOOK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60 * 60);

thread_local! {
    /// The command that starts the new version, once this one has ended.
    static NEXT: RefCell<Option<Vec<OsString>>> = const { RefCell::new(None) };
}

/// What the banner says, and what its button does.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Nothing,
    /// Offers the update.
    Available(Package),
    Downloading(Version),
    Installing(Version),
    /// Installed; the command starts it.
    Installed(Version, Vec<OsString>),
}

/// The window's updates. Lives as long as its actions.
pub struct Updates {
    window: glib::WeakRef<Window>,
    stage: RefCell<Stage>,
    installed: OnceCell<Installed>,
}

impl Updates {
    pub fn new(window: &Window) -> Rc<Self> {
        let this = Rc::new(Self {
            window: window.downgrade(),
            stage: RefCell::default(),
            installed: OnceCell::new(),
        });
        window
            .imp()
            .update_banner
            .connect_button_clicked(glib::clone!(
                #[strong]
                this,
                move |_| this.go_on()
            ));
        this
    }

    /// Look now and then, for as long as the window is there.
    pub fn watch(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut wait = FIRST_LOOK;
            loop {
                glib::timeout_future(wait).await;
                let Some(this) = this.upgrade().filter(|t| t.window.upgrade().is_some()) else {
                    return;
                };
                wait = LOOK_EVERY;
                // One that cannot replace itself has no use for the news.
                let wanted = AppSettings::load().look_for_updates
                    && *this.stage.borrow() == Stage::Nothing
                    && this.installed().await.extension().is_some();
                if !wanted {
                    continue;
                }
                match look(this.installed().await).await {
                    Ok(Found::Newer(package)) => {
                        let skipped = AppSettings::load().skipped_version;
                        if package.version.to_string() != skipped {
                            this.show(Stage::Available(package));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::info!(error, "could not look for updates");
                        wait = RETRY;
                    }
                }
            }
        });
    }

    /// "Check for Updates" in the menu: look now, and say what came of it.
    pub fn look_now(self: &Rc<Self>) {
        let this = Rc::clone(self);
        glib::spawn_future_local(async move {
            if *this.stage.borrow() != Stage::Nothing {
                // Known already, or under way.
                return this.go_on();
            }
            match look(this.installed().await).await {
                Ok(Found::Newer(package)) => {
                    this.show(Stage::Available(package));
                    this.go_on();
                }
                Ok(Found::NoPackage(version)) => this.only_tell(version),
                Ok(Found::Newest) => this.say(&format!(
                    "TuxVitals {} is the newest version",
                    crate::config::VERSION
                )),
                Err(error) => this.say(&error),
            }
        });
    }

    /// How this TuxVitals was installed, found out once.
    async fn installed(&self) -> Installed {
        if let Some(known) = self.installed.get() {
            return known.clone();
        }
        let found = gio::spawn_blocking(Installed::detect)
            .await
            .unwrap_or(Installed::Other);
        tracing::info!(?found, "how this TuxVitals was installed");
        self.installed.get_or_init(|| found).clone()
    }

    /// What the stage leads to: the offer, or the start of the new version.
    fn go_on(self: &Rc<Self>) {
        let stage = self.stage.borrow().clone();
        match stage {
            Stage::Available(package) => self.offer(package),
            Stage::Installed(_, command) => {
                NEXT.set(Some(command));
                if let Some(window) = self.window.upgrade() {
                    let _ = WidgetExt::activate_action(&window, "app.quit", None);
                }
            }
            Stage::Nothing | Stage::Downloading(_) | Stage::Installing(_) => {}
        }
    }

    /// Say what an update does, and do it when the user agrees.
    fn offer(self: &Rc<Self>, package: Package) {
        let (Some(window), Some(installed)) = (self.window.upgrade(), self.installed.get()) else {
            return;
        };
        let dialog = dialog(package.version, &what_happens(installed));
        dialog.add_responses(&[
            ("later", "_Not Now"),
            ("skip", "_Skip This Version"),
            ("update", "_Update"),
        ]);
        dialog.set_response_appearance("update", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("update"));
        dialog.set_close_response("later");
        let this = Rc::clone(self);
        let installed = installed.clone();
        dialog.choose(
            Some(&window),
            gio::Cancellable::NONE,
            move |response| match response.as_str() {
                "update" => {
                    glib::spawn_future_local(this.install(package, installed));
                }
                "skip" => {
                    let version = package.version.to_string();
                    AppSettings::change(|s| s.skipped_version = version);
                    this.show(Stage::Nothing);
                }
                _ => {}
            },
        );
    }

    /// There is a newer version, but nothing here to replace this one with.
    fn only_tell(&self, version: Version) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let dialog = dialog(
            version,
            "This TuxVitals did not come from one of the release's packages for this computer, \
             so it cannot replace itself. Update it the way you installed it.",
        );
        dialog.add_responses(&[("close", "_Close")]);
        dialog.present(Some(&window));
    }

    async fn install(self: Rc<Self>, package: Package, installed: Installed) {
        let version = package.version;
        self.show(Stage::Downloading(version));
        let fetched = || self.show(Stage::Installing(version));
        let stage = match install::install(package.clone(), installed, fetched).await {
            Ok(command) => {
                tracing::info!(%version, "updated");
                Stage::Installed(version, command)
            }
            Err(outcome) => {
                if let Outcome::Failed(message) = outcome {
                    tracing::warn!(message, "not updated");
                    self.say(&message);
                }
                Stage::Available(package)
            }
        };
        self.show(stage);
    }

    fn show(&self, stage: Stage) {
        if let Some(window) = self.window.upgrade() {
            let banner = &window.imp().update_banner;
            let (title, button) = words(&stage);
            banner.set_title(&title);
            banner.set_button_label(button);
            banner.set_revealed(stage != Stage::Nothing);
        }
        self.stage.replace(stage);
    }

    fn say(&self, text: &str) {
        if let Some(window) = self.window.upgrade() {
            window.imp().toasts.add_toast(toast::plain(text));
        }
    }
}

/// What looking came to.
enum Found {
    /// This is the newest version.
    Newest,
    Newer(Package),
    /// There is a newer version, but no package of it that replaces this.
    NoPackage(Version),
}

async fn look(installed: Installed) -> Result<Found, String> {
    let release = gio::spawn_blocking(install::newest)
        .await
        .unwrap_or_else(|_| Err(String::from("Could not look for updates")))?;
    if Version::own().is_none_or(|own| release.version <= own) {
        return Ok(Found::Newest);
    }
    let package = installed
        .extension()
        .and_then(|extension| release.package(std::env::consts::ARCH, extension));
    Ok(package.map_or(Found::NoPackage(release.version), |p| {
        Found::Newer(p.clone())
    }))
}

/// The banner's text, and its button's.
fn words(stage: &Stage) -> (String, Option<&'static str>) {
    let with = |text: &str, version: &Version| format::fmt(text, &[("version", version)]);
    match stage {
        Stage::Nothing => (String::new(), None),
        Stage::Available(package) => (
            with("TuxVitals {version} is available", &package.version),
            Some("_Update…"),
        ),
        Stage::Downloading(version) => (with("Downloading TuxVitals {version}…", version), None),
        Stage::Installing(version) => (with("Installing TuxVitals {version}…", version), None),
        Stage::Installed(version, _) => (
            with("TuxVitals {version} is installed", version),
            Some("_Restart"),
        ),
    }
}

/// What happens when the user agrees, for each kind of installation.
fn what_happens(installed: &Installed) -> String {
    let own = crate::config::VERSION;
    match installed {
        Installed::AppImage(image) => format!(
            "The new AppImage is downloaded from GitHub and takes the place of {} in its folder.",
            image.file_name().unwrap_or_default().to_string_lossy()
        ),
        Installed::Package(_) => format!(
            "The package is downloaded from GitHub, and your package manager installs it over \
             version {own}. That needs an administrator's password."
        ),
        Installed::Flatpak { .. } | Installed::Other => {
            format!("The Flatpak is downloaded from GitHub and installed over version {own}.")
        }
    }
}

fn dialog(version: Version, body: &str) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(
        Some(&format!("TuxVitals {version} Is Available")),
        Some(body),
    );
    dialog.set_extra_child(Some(&gtk::LinkButton::with_label(
        &version.page(),
        "What Is New",
    )));
    dialog
}

/// Start the version that was just installed, if the user asked for it, in the
/// place of this process. Called once the application has ended and its name
/// on the session bus is free.
pub fn start_next() {
    use std::os::unix::process::CommandExt;
    let Some(command) = NEXT.take() else {
        return;
    };
    if let [program, args @ ..] = command.as_slice() {
        // Comes back only when it fails.
        let error = std::process::Command::new(program).args(args).exec();
        tracing::error!(%error, "cannot start the new version");
    }
}

/// Whether this TuxVitals can replace itself. Asks the package managers: not
/// for the main thread.
pub fn possible() -> bool {
    Installed::detect().extension().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_banner_has_a_button_only_when_there_is_something_to_do() {
        let version = Version::parse("9.0.0").unwrap();
        let package = Package {
            version,
            name: String::new(),
            sha256: String::new(),
        };
        let button = |stage| words(&stage).1.is_some();
        assert!(button(Stage::Available(package)));
        assert!(button(Stage::Installed(version, Vec::new())));
        assert!(!button(Stage::Downloading(version)));
        assert!(!button(Stage::Installing(version)));
        let (text, _) = words(&Stage::Installing(version));
        assert_eq!(text, "Installing TuxVitals 9.0.0…");
    }
}

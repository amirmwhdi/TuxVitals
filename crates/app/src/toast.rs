//! Toasts with text from outside TuxVitals: process names, error messages.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::gio;

/// Where a toast is seen now: `wanted`, or the main window's own place when
/// that is no longer on screen (its dialog was closed, another page is open).
pub fn on_screen(wanted: &adw::ToastOverlay) -> adw::ToastOverlay {
    if wanted.is_mapped() {
        return wanted.clone();
    }
    gio::Application::default()
        .and_downcast::<gtk::Application>()
        .and_then(|app| {
            app.windows()
                .into_iter()
                .find_map(|w| w.downcast::<crate::window::Window>().ok())
        })
        .map_or_else(|| wanted.clone(), |window| window.imp().toasts.get())
}

/// A toast that shows `text` as it is. A plain `adw::Toast` reads its title
/// as markup, and an `&` or `<` in it leaves the toast empty.
pub fn plain(text: &str) -> adw::Toast {
    // The order matters: the title is read as it is set.
    let toast = adw::Toast::new("");
    toast.set_use_markup(false);
    toast.set_title(text);
    toast
}

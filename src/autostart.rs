//! "Open in tray on startup": an autostart entry that runs the app in the background.

use rune::login_item::{self, LoginItemOptions};

use crate::APP_ID;

fn options() -> LoginItemOptions {
    LoginItemOptions::new().app_id(APP_ID).display_name("NOS RGB").arg("--background")
}

pub fn enabled() -> bool {
    login_item::status_with(&options()).is_enabled()
}

pub fn set(on: bool) -> Result<bool, String> {
    login_item::set_enabled_with(on, &options())
        .map(|status| status.is_enabled())
        .map_err(|e| format!("The startup setting could not be changed: {e}"))
}

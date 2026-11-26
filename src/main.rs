#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod appearance;
#[cfg(windows)]
mod artwork;
#[cfg(windows)]
mod file_dialog;
#[cfg(windows)]
mod media;
#[cfg(any(windows, test))]
mod playlist;
#[cfg(windows)]
mod spectrum;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() {
    if let Err(error) = ui::run() {
        ui::startup_error(&error);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("PlayLaist berjalan di Windows.");
}

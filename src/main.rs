#![windows_subsystem = "windows"]
mod annotation;
mod app;
mod automation;
mod capture;
mod overlay;
mod selection;
mod settings;
mod settings_window;
mod snap;
mod toolbar;
mod tray;
mod ui;
mod window_bounds;

use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, LibraryLoader::*, Memory::*, Registry::*, Threading::*},
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn main() {
    unsafe { app::run() }
}

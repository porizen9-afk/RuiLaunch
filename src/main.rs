#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
mod core;
mod frames;
#[cfg(windows)]
mod platform;
mod power;
mod stability;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
fn main() {
    ui::show()
}
#[cfg(not(windows))]
fn main() {
    println!("This GUI targets Windows 10/11 x64. Use cargo test for host checks.")
}

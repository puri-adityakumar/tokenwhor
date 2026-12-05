#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod data;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod native;
#[cfg(target_os = "macos")]
mod status;
#[cfg(any(target_os = "windows", target_os = "linux"))]
mod tray;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod view;

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn main() {
    native::run();
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn main() {
    eprintln!("tokenwhor-desktop is available on macOS, Windows and Linux.");
    std::process::exit(1);
}

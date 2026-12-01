#[cfg(target_os = "macos")]
mod data;
#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
mod status;
#[cfg(target_os = "macos")]
mod view;

#[cfg(target_os = "macos")]
fn main() {
    native::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("tokenwhor-desktop is available on macOS.");
    std::process::exit(1);
}

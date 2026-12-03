#[cfg(target_os = "linux")]
#[path = "tray/linux.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "tray/windows.rs"]
mod platform;

#[cfg(target_os = "windows")]
pub use platform::position_panel;
#[cfg(target_os = "linux")]
pub use platform::{panel_bounds, set_x11_title};

use std::error::Error;
use std::io::{self, BufRead, BufReader, Cursor, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use futures::channel::mpsc as async_mpsc;
use serde::{Deserialize, Serialize};

pub const QUIT_TRAY: i32 = 42;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Anchor {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Request {
    Toggle(Anchor),
    Dashboard,
}

enum Event {
    Show(Request),
    Quit,
}

/// GPUI's Windows and Linux event loops stop when their last window closes.
/// Keep the tray alive separately and start one GPUI process on demand for
/// both windows. Its inherited pipes handle repeated clicks and shutdown.
pub fn run() -> Result<(), Box<dyn Error>> {
    let (tx, rx) = mpsc::channel();
    let _tray = platform::StatusItem::new(tx)?;
    let mut gui: Option<Gui> = None;
    loop {
        if let Some(process) = gui.as_mut()
            && let Some(status) = process.child.try_wait()?
        {
            if status.code() == Some(QUIT_TRAY) {
                break;
            }
            gui = None;
        }
        let event = if gui.is_some() {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(event) => event,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(event) => event,
                Err(_) => break,
            }
        };
        let Event::Show(request) = event else { break };
        if let Some(process) = gui.as_mut() {
            if process.send(request).is_ok() {
                continue;
            }
            // A window can close while a tray click is in flight. Retry with
            // a fresh process if the old event loop never received the click.
            let status = gui.take().unwrap().wait()?;
            if status.code() == Some(QUIT_TRAY) {
                break;
            }
        }
        match Gui::start(request) {
            Ok(process) => gui = Some(process),
            Err(error) => eprintln!("tokenwhor-desktop: could not open tray window: {error}"),
        }
    }
    if let Some(process) = gui {
        process.wait()?;
    }
    Ok(())
}

struct Gui {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Gui {
    fn start(request: Request) -> io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--tray-window")
            .args(std::env::args_os().skip(1))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut process = Self {
            child,
            input,
            output,
        };
        if let Err(error) = process.send(request) {
            let _ = process.wait();
            return Err(error);
        }
        Ok(process)
    }

    fn send(&mut self, request: Request) -> io::Result<()> {
        serde_json::to_writer(&mut self.input, &request)?;
        self.input.write_all(b"\n")?;
        self.input.flush()?;
        let mut line = String::new();
        loop {
            if self.output.read_line(&mut line)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "GUI process exited",
                ));
            }
            if line.trim_end() == "ready" {
                return Ok(());
            }
            line.clear();
        }
    }

    fn wait(self) -> io::Result<ExitStatus> {
        let Self {
            mut child, input, ..
        } = self;
        drop(input);
        child.wait()
    }
}

pub fn gui_requests() -> io::Result<(Request, async_mpsc::UnboundedReceiver<Request>)> {
    let mut first = String::new();
    io::stdin().read_line(&mut first)?;
    let first = serde_json::from_str(&first)?;
    let (tx, rx) = async_mpsc::unbounded();
    std::thread::spawn(move || {
        for line in io::stdin().lines() {
            let Ok(request) = line.and_then(|line| Ok(serde_json::from_str(&line)?)) else {
                break;
            };
            if tx.unbounded_send(request).is_err() {
                break;
            }
        }
    });
    Ok((first, rx))
}

pub fn acknowledge() {
    let _ = writeln!(io::stdout(), "ready");
}

fn icon() -> Result<(Vec<u8>, u32, u32), png::DecodingError> {
    let decoder = png::Decoder::new(Cursor::new(include_bytes!("../assets/status-mark.png")));
    let mut reader = decoder.read_info()?;
    let mut rgba = vec![0; reader.output_buffer_size().expect("embedded icon size")];
    let info = reader.next_frame(&mut rgba)?;
    rgba.truncate(info.buffer_size());
    debug_assert_eq!(info.color_type, png::ColorType::Rgba);
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel[..3].copy_from_slice(&[229, 169, 60]);
    }
    Ok((rgba, info.width, info.height))
}

/// Position the widget along the nearest edge of the usable monitor area.
/// Coordinates and sizes use the same units as the supplied work area.
fn panel_origin(
    anchor: Anchor,
    [left, top, right, bottom]: [i32; 4],
    [width, height]: [i32; 2],
) -> (i32, i32) {
    let edges = [
        (anchor.x - left, left + 6, anchor.y - height / 2),
        (anchor.y - top, anchor.x - width / 2, top + 6),
        (right - anchor.x, right - width - 6, anchor.y - height / 2),
        (bottom - anchor.y, anchor.x - width / 2, bottom - height - 6),
    ];
    let (_, x, y) = edges.into_iter().min_by_key(|edge| edge.0).unwrap();
    (
        x.clamp(left, left.max(right - width)),
        y.clamp(top, top.max(bottom - height)),
    )
}

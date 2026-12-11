//! `plughost screenshot`: opens a plugin's editor and saves one picture of its window as a PNG
//! file.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use crate::errors::{CHAIN, EDITOR, NO_EDITOR_WINDOW, PNG_WRITE, SCREENSHOT, WRITE};
use crate::json::{self, Class, Output};
use crate::open::Plugin;
use crate::{Exit, ToolError, state};

/// The schema of `screenshot --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// The rate the plugin is prepared at.
const RATE: f64 = 48_000.0;

#[derive(clap::Args)]
pub struct Arguments {
    #[command(flatten)]
    plugin: Plugin,
    /// The PNG file to write
    #[arg(long, value_name = "FILE")]
    out: PathBuf,
    /// Restore the plugin from this state file first
    #[arg(long, value_name = "FILE", conflicts_with = "chain")]
    state: Option<PathBuf>,
    /// How long the editor draws before the picture, in milliseconds
    #[arg(long, value_name = "MS", default_value_t = 1000)]
    wait: u64,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

impl Arguments {
    pub fn json(&self) -> bool {
        self.json
    }
}

/// One picture of a window.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Red, green, blue and alpha bytes of each pixel, row by row from the top.
    pub rgba: Vec<u8>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Taken {
    pub class: Class,
    pub slot: usize,
    pub path: String,
    /// The picture's size in pixels.
    pub width: usize,
    pub height: usize,
}

/// How long the window server may take to list a window that just opened, on macOS.
#[cfg(target_os = "macos")]
pub const LISTED: Duration = Duration::from_secs(2);

/// One picture of the editor of `slot`, which is open.
pub fn picture(chain: &mut plughost::Chain, slot: usize) -> Result<Picture, ToolError> {
    let window = chain
        .editor_window(slot)
        .map_err(|error| ToolError::new(CHAIN, &error))?
        .ok_or_else(|| ToolError::message(NO_EDITOR_WINDOW.to_owned()))?;
    capture(window)
}

/// The whole window, its title bar included, through ScreenCaptureKit.
#[cfg(target_os = "macos")]
fn capture(window: u64) -> Result<Picture, ToolError> {
    use plughost_capture::CaptureError;

    let window =
        u32::try_from(window).map_err(|_| ToolError::message(NO_EDITOR_WINDOW.to_owned()))?;
    let listed = std::time::Instant::now() + LISTED;
    let shot = loop {
        match plughost_capture::screenshot_window(window) {
            Err(CaptureError::NoWindow) if std::time::Instant::now() < listed => {
                std::thread::sleep(Duration::from_millis(50));
            }
            shot => break shot.map_err(|error| ToolError::new(SCREENSHOT, &error))?,
        }
    };
    Ok(Picture {
        width: shot.width,
        height: shot.height,
        rgba: shot.rgba,
    })
}

/// The inside of the window, without its title bar, as the window draws it into a bitmap.
#[cfg(windows)]
fn capture(window: u64) -> Result<Picture, ToolError> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
    };

    let failed = || ToolError::new(SCREENSHOT, &io::Error::last_os_error());
    let window = window as HWND;
    // The helper's windows are aware of each monitor's scale; this thread reads their size and
    // pixels unscaled only when it is too.
    // SAFETY: a predefined awareness context; the thread's previous one is set back below.
    let previous =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let result = print(window, failed);
    // SAFETY: the context this thread had before.
    unsafe { SetThreadDpiAwarenessContext(previous) };
    result
}

/// Prints `window`'s client area, DirectX and other composed content included, into a bitmap and
/// reads its pixels.
#[cfg(windows)]
fn print(
    window: windows_sys::Win32::Foundation::HWND,
    failed: impl Fn() -> ToolError,
) -> Result<Picture, ToolError> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    };
    use windows_sys::Win32::Storage::Xps::{PW_CLIENTONLY, PrintWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, PW_RENDERFULLCONTENT};

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` is a live RECT; a window handle that is no longer valid fails the call.
    if unsafe { GetClientRect(window, &mut rect) } == 0 {
        return Err(failed());
    }
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width <= 0 || height <= 0 {
        return Err(failed());
    }
    // SAFETY: the screen's device context, released below.
    let screen = unsafe { GetDC(std::ptr::null_mut()) };
    // SAFETY: a memory device context compatible with the screen, deleted below.
    let memory = unsafe { CreateCompatibleDC(screen) };
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative: rows from the top.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default()],
    };
    let mut bits = std::ptr::null_mut();
    // SAFETY: `info` describes a 32-bit top-down bitmap and `bits` receives its pixels, which
    // live until the bitmap is deleted below.
    let bitmap = unsafe {
        CreateDIBSection(
            memory,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        )
    };
    let result = if bits.is_null() {
        let error = failed();
        if !bitmap.is_null() {
            // SAFETY: a bitmap made above and selected into no context.
            unsafe { DeleteObject(bitmap) };
        }
        Err(error)
    } else {
        // SAFETY: a live device context and bitmap; the previous object is selected back below.
        let previous = unsafe { SelectObject(memory, bitmap) };
        // SAFETY: a window handle and a device context with a bitmap of the window's client size
        // selected into it.
        let printed =
            unsafe { PrintWindow(window, memory, PW_CLIENTONLY | PW_RENDERFULLCONTENT) } != 0;
        let pixels = width as usize * height as usize;
        let rgba = printed.then(|| {
            // SAFETY: the bitmap holds `width` by `height` four-byte pixels with no padding, and
            // lives until it is deleted below.
            let bgra = unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), pixels * 4) };
            bgra.chunks_exact(4)
                .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], 255])
                .collect::<Vec<u8>>()
        });
        // SAFETY: selects back the object the context held, then deletes the bitmap it no
        // longer holds.
        unsafe {
            SelectObject(memory, previous);
            DeleteObject(bitmap);
        }
        rgba.map(|rgba| Picture {
            width: width as usize,
            height: height as usize,
            rgba,
        })
        .ok_or_else(failed)
    };
    // SAFETY: the context made and the one taken above, each released once.
    unsafe {
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
    result
}

/// Creates the file `path` for a PNG file, before the plugin opens, so that a path that cannot
/// be written fails at once.
pub fn create(path: &Path) -> Result<File, ToolError> {
    File::create(path).map_err(|error| ToolError::new(PNG_WRITE, &error))
}

/// Writes `picture` to `file`, created at `path`, as an 8-bit RGBA PNG file, and removes the file
/// when it cannot.
pub fn write_png(picture: &Picture, file: File, path: &Path) -> Result<(), ToolError> {
    let written = encode(picture, file);
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

fn encode(picture: &Picture, file: File) -> Result<(), ToolError> {
    let png_error = |error: &dyn std::error::Error| ToolError::new(PNG_WRITE, error);
    let mut encoder = png::Encoder::new(
        io::BufWriter::new(file),
        picture.width as u32,
        picture.height as u32,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|error| png_error(&error))?;
    writer
        .write_image_data(&picture.rgba)
        .map_err(|error| png_error(&error))?;
    writer.finish().map_err(|error| png_error(&error))
}

pub fn screenshot(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let file = create(&arguments.out)?;
    let opened = opened(helper, arguments);
    let taken = match opened {
        Ok(mut opened) => on_chain(
            &mut opened.chain,
            opened.slot,
            opened.class.clone(),
            (file, &arguments.out),
            Duration::from_millis(arguments.wait),
        )?,
        Err(error) => {
            drop(file);
            let _ = std::fs::remove_file(&arguments.out);
            return Err(error);
        }
    };
    let written = if arguments.json {
        json::write(OUTPUT, &taken, out)
    } else {
        writeln!(
            out,
            "{} | {} | {}\n{} by {} pixels written to {}",
            taken.class.name,
            taken.class.vendor,
            taken.class.id,
            taken.width,
            taken.height,
            taken.path
        )
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

/// Opens the plugin, prepared, with its state file restored.
fn opened(helper: &Path, arguments: &Arguments) -> Result<crate::open::Opened, ToolError> {
    let found = arguments.plugin.find(helper)?;
    let restored = match &arguments.state {
        Some(path) => Some(state::load(found.plugin(), path)?),
        None => None,
    };
    let mut opened = found.open(helper, restored, &[])?;
    opened.prepare(RATE)?;
    Ok(opened)
}

/// Takes a picture of the editor of `slot` of `chain` and writes it to `file`, created at its
/// path. A closed editor opens without taking the focus, draws for `wait`, and closes after the
/// picture; an open one is taken as it is. The file is removed when no picture is written to it.
pub fn on_chain(
    chain: &mut plughost::Chain,
    slot: usize,
    class: Class,
    (file, path): (File, &Path),
    wait: Duration,
) -> Result<Taken, ToolError> {
    let pictured = (|| {
        let open = chain
            .editor_open(slot)
            .map_err(|error| ToolError::new(CHAIN, &error))?;
        if open {
            return picture(chain, slot);
        }
        chain
            .open_editor_without_focus(slot)
            .map_err(|error| ToolError::new(EDITOR, &error))?;
        std::thread::sleep(wait);
        let picture = picture(chain, slot);
        let closed = chain
            .close_editor(slot)
            .map_err(|error| ToolError::new(CHAIN, &error));
        let picture = picture?;
        closed.map(|()| picture)
    })();
    let picture = match pictured {
        Ok(picture) => picture,
        Err(error) => {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
    };
    write_png(&picture, file, path)?;
    Ok(Taken {
        class,
        slot,
        path: path.display().to_string(),
        width: picture.width,
        height: picture.height,
    })
}

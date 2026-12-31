//! `plughost screenshot`: opens a plugin's editor and saves one picture of its window as a PNG
//! file.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;

use crate::errors::{CHAIN, EDITOR, NO_EDITOR_WINDOW, PNG_WRITE, SCREENSHOT, WRITE};
use crate::json::{self, Class, Output};
use crate::open::Plugin;
use crate::{Exit, ToolError, state};

/// The schema of `screenshot --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// The rate the plugin is prepared at.
const RATE: f64 = 48_000.0;

#[derive(clap::Args)]
pub(crate) struct Arguments {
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
    pub(crate) fn json(&self) -> bool {
        self.json
    }
}

/// One picture of a window.
pub(crate) struct Picture {
    pub width: usize,
    pub height: usize,
    /// Red, green, blue and alpha bytes of each pixel, row by row from the top.
    pub rgba: Vec<u8>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Taken {
    pub class: Class,
    pub slot: usize,
    pub path: String,
    /// The picture's size in pixels.
    pub width: usize,
    pub height: usize,
}

/// How long the window server may take to list a window that just opened, on macOS.
#[cfg(target_os = "macos")]
pub(crate) const LISTED: Duration = Duration::from_secs(2);

/// One picture of the editor of `slot`, which is open.
pub(crate) fn picture(chain: &mut plughost::Chain, slot: usize) -> Result<Picture, ToolError> {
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
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the window server lists a new window when it does; nothing signals it"
                )]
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

/// The inside of the window, without its title bar, as the display server holds it: whole even
/// where other windows cover it or it reaches past the screen, which the Composite extension
/// keeps for it from here on.
#[cfg(target_os = "linux")]
fn capture(window: u64) -> Result<Picture, ToolError> {
    use x11rb::connection::Connection;
    use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder};

    /// How long an editor has to draw its window again.
    const REDRAW: std::time::Duration = std::time::Duration::from_millis(300);

    let failed = |error: &dyn std::error::Error| ToolError::new(SCREENSHOT, error);
    let window =
        u32::try_from(window).map_err(|_| ToolError::message(NO_EDITOR_WINDOW.to_owned()))?;
    let (connection, _) = x11rb::connect(None).map_err(|error| failed(&error))?;
    let image = (|| {
        connection.composite_query_version(0, 4)?.reply()?;
        // Lasts as long as this connection, and joins a compositing window manager's own.
        connection
            .composite_redirect_window(window, Redirect::AUTOMATIC)?
            .check()?;
        // Without a compositing window manager the kept picture starts as a copy of the screen,
        // with the windows over this one, and the editor is told to draw it anew.
        #[expect(
            clippy::disallowed_methods,
            reason = "nothing signals that another process has drawn its window"
        )]
        std::thread::sleep(REDRAW);
        let pixmap = connection.generate_id()?;
        connection
            .composite_name_window_pixmap(window, pixmap)?
            .check()?;
        let size = connection.get_geometry(pixmap)?.reply()?;
        // The pixmap holds the window with its border.
        let border = connection.get_geometry(window)?.reply()?.border_width;
        let (width, height) = (size.width - 2 * border, size.height - 2 * border);
        let image = connection
            .get_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                border as i16,
                border as i16,
                width,
                height,
                u32::MAX,
            )?
            .reply()?;
        let visual = connection.get_window_attributes(window)?.reply()?.visual;
        Ok::<_, x11rb::errors::ReplyOrIdError>((width, height, image, visual))
    })();
    let (width, height, image, visual) = image.map_err(|error| failed(&error))?;
    let setup = connection.setup();
    let four_bytes = setup
        .pixmap_formats
        .iter()
        .any(|format| format.depth == image.depth && format.bits_per_pixel == 32);
    let visual = setup
        .roots
        .iter()
        .flat_map(|screen| &screen.allowed_depths)
        .flat_map(|depth| &depth.visuals)
        .find(|known| known.visual_id == visual);
    let Some(visual) = visual.filter(|visual| {
        four_bytes
            && [visual.red_mask, visual.green_mask, visual.blue_mask]
                .iter()
                .all(|mask| mask.count_ones() >= 8)
    }) else {
        return Err(ToolError::message(format!(
            "{SCREENSHOT}: its pixels are not of at least eight bits a colour in four bytes"
        )));
    };
    let big_endian = setup.image_byte_order == ImageOrder::MSB_FIRST;
    let rgba = image
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|bytes| {
            let pixel = if big_endian {
                u32::from_be_bytes(*bytes)
            } else {
                u32::from_le_bytes(*bytes)
            };
            [
                colour(pixel, visual.red_mask),
                colour(pixel, visual.green_mask),
                colour(pixel, visual.blue_mask),
                255,
            ]
        })
        .collect();
    Ok(Picture {
        width: usize::from(width),
        height: usize::from(height),
        rgba,
    })
}

/// The eight highest bits of the colour that `mask`, of at least eight bits, has in `pixel`: a
/// display of 30 bits a pixel has ten a colour.
#[cfg(target_os = "linux")]
fn colour(pixel: u32, mask: u32) -> u8 {
    ((pixel & mask) >> (mask.trailing_zeros() + mask.count_ones() - 8)) as u8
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
            bgra.as_chunks::<4>()
                .0
                .iter()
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

/// A PNG file being written: a new file beside its path, which takes the path once the picture is
/// in it. A file already at the path stays as it was until then; the new file goes when this does.
pub(crate) struct Png {
    file: Option<File>,
    partial: PathBuf,
    path: PathBuf,
}

/// Creates the new file for a PNG file at `path`, before the plugin opens, so that a folder that
/// cannot be written fails at once.
pub(crate) fn create(path: &Path) -> Result<Png, ToolError> {
    static CREATED: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().ok_or_else(|| {
        ToolError::message(format!(
            "the PNG file's path names no file: {}",
            path.display()
        ))
    })?;
    // A run that was interrupted leaves its file, which a later process of the same ID passes.
    loop {
        let count = CREATED.fetch_add(1, Ordering::Relaxed);
        let mut partial = name.to_owned();
        partial.push(OsString::from(format!(
            ".{}-{count}.partial",
            std::process::id()
        )));
        let partial = path.with_file_name(partial);
        match File::options().write(true).create_new(true).open(&partial) {
            Ok(file) => {
                return Ok(Png {
                    file: Some(file),
                    partial,
                    path: path.to_owned(),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(ToolError::new(PNG_WRITE, &error)),
        }
    }
}

impl Png {
    /// Writes `picture` as an 8-bit RGBA PNG file, which then takes the path.
    fn write(
        mut self,
        picture: &Picture,
        cancelled: impl FnOnce() -> bool,
    ) -> Result<(), ToolError> {
        let Some(file) = self.file.take() else {
            return Err(ToolError::message(PNG_WRITE.to_owned()));
        };
        encode(picture, file)?;
        // Cancellation during capture or encoding must leave any earlier picture in place.
        if cancelled() {
            return Err(cancelled_picture());
        }
        fs::rename(&self.partial, &self.path).map_err(|error| ToolError::new(PNG_WRITE, &error))
    }
}

impl Drop for Png {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.partial);
    }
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

pub(crate) fn screenshot(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let taken = from_arguments(helper, arguments, let_draw, || false)?;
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

/// Takes a picture without a persistent handle, for the command or an MCP call.
pub(crate) fn from_arguments(
    helper: &Path,
    arguments: &Arguments,
    wait: impl FnOnce(Duration),
    cancelled: impl Fn() -> bool,
) -> Result<Taken, ToolError> {
    let png = create(&arguments.out)?;
    let mut plugin = opened(helper, arguments)?;
    let opened = show(&mut plugin.chain, plugin.slot)?;
    if opened {
        wait(Duration::from_millis(arguments.wait));
    }
    take(
        &mut plugin.chain,
        plugin.slot,
        plugin.class.clone(),
        png,
        opened,
        cancelled,
    )
}

fn cancelled_picture() -> ToolError {
    ToolError::message("the screenshot was cancelled".to_owned())
}

/// Opens the editor of `slot` of `chain`, without taking the focus, when it is closed, and says
/// whether it did.
pub(crate) fn show(chain: &mut plughost::Chain, slot: usize) -> Result<bool, ToolError> {
    let open = chain
        .editor_open(slot)
        .map_err(|error| ToolError::new(CHAIN, &error))?;
    if !open {
        chain
            .open_editor_without_focus(slot)
            .map_err(|error| ToolError::new(EDITOR, &error))?;
    }
    Ok(!open)
}

/// Gives an editor that opened `wait` to draw.
fn let_draw(wait: Duration) {
    #[expect(
        clippy::disallowed_methods,
        reason = "the editor is given the time asked for to draw; nothing signals that it has"
    )]
    std::thread::sleep(wait);
}

/// Takes the picture of the open editor of `slot` and writes it to `png`; an editor that `opened`
/// for it closes.
pub(crate) fn take(
    chain: &mut plughost::Chain,
    slot: usize,
    class: Class,
    png: Png,
    opened: bool,
    cancelled: impl Fn() -> bool,
) -> Result<Taken, ToolError> {
    let picture = if cancelled() {
        Err(cancelled_picture())
    } else {
        picture(chain, slot)
    };
    if opened {
        // The picture stands without it: an editor that does not close here closes with the chain.
        let _ = chain.close_editor(slot);
    }
    let picture = picture?;
    let path = png.path.display().to_string();
    png.write(&picture, cancelled)?;
    Ok(Taken {
        class,
        slot,
        path,
        width: picture.width,
        height: picture.height,
    })
}

#[test]
fn cancelling_a_picture_keeps_the_previous_file_and_removes_the_partial_one() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("editor.png");
    fs::write(&path, b"previous").unwrap();
    let png = create(&path).unwrap();
    let partial = png.partial.clone();
    let picture = Picture {
        width: 1,
        height: 1,
        rgba: vec![0, 0, 0, 255],
    };
    assert!(png.write(&picture, || true).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"previous");
    assert!(!partial.exists());
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::colour;

    #[test]
    fn a_colour_is_its_eight_highest_bits_at_24_and_30_bits_a_pixel() {
        let at = |pixel, masks: [u32; 3]| masks.map(|mask| colour(pixel, mask));
        assert_eq!(
            at(0x0012_80ff, [0x00ff_0000, 0xff00, 0xff]),
            [0x12, 0x80, 0xff]
        );
        let pixel = (0x12 << 2 | 1) << 20 | (0x80 << 2) << 10 | 0x3ff;
        assert_eq!(
            at(pixel, [0x3ff0_0000, 0x000f_fc00, 0x3ff]),
            [0x12, 0x80, 0xff]
        );
    }
}

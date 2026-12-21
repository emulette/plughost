//! The Metal layer the `repaint` variant's editor view presents its frames through, as an editor
//! drawn with Metal does: each frame is a drawable cleared to one colour and presented by its own
//! command buffer, the other colour each time. Like such an editor, it keeps the frames presented
//! and not yet shown to one fewer than the layer has drawables, leaving one for the frame on
//! screen, counts each down as Metal reports it shown, and skips a frame when none is free rather
//! than wait for a drawable on the main thread.

use std::cell::Cell;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use block2::RcBlock;
use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_app_kit::NSView;
use objc2_foundation::NSSize;

#[link(name = "Metal", kind = "framework")]
unsafe extern "C" {
    fn MTLCreateSystemDefaultDevice() -> *mut AnyObject;
}

// CAMetalLayer, looked up by name, is QuartzCore's.
#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}

/// `MTLPixelFormatBGRA8Unorm`.
const BGRA8_UNORM: usize = 80;
/// `MTLLoadActionClear`.
const LOAD_CLEAR: usize = 2;
/// `MTLStoreActionStore`.
const STORE: usize = 1;

/// `MTLClearColor`.
#[repr(C)]
#[derive(Clone, Copy)]
struct ClearColor {
    red: f64,
    green: f64,
    blue: f64,
    alpha: f64,
}

// SAFETY: the struct has MTLClearColor's layout and encoding: four doubles.
unsafe impl Encode for ClearColor {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[f64::ENCODING, f64::ENCODING, f64::ENCODING, f64::ENCODING],
    );
}

/// Frames the layers presented, reported in the `repaint` variant's state.
static PRESENTED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn presented() -> u64 {
    PRESENTED.load(Ordering::Relaxed)
}

pub(crate) struct MetalLayer {
    layer: Retained<AnyObject>,
    queue: Retained<AnyObject>,
    /// The frames presented and not yet shown.
    in_flight: Arc<AtomicUsize>,
    /// The last frame presented was red, not green.
    red: Cell<bool>,
}

impl MetalLayer {
    /// Puts a Metal layer of `view`'s size over the view's own layer, or gives `None` without a
    /// Metal device.
    pub(crate) fn attach(view: &NSView) -> Option<MetalLayer> {
        // SAFETY: MTLCreateSystemDefaultDevice takes no argument and returns a retained device
        // or null.
        let device: Retained<AnyObject> =
            unsafe { Retained::from_raw(MTLCreateSystemDefaultDevice()) }?;
        // SAFETY: `newCommandQueue` is a method of every Metal device; it returns a retained
        // queue or nil.
        let queue: Option<Retained<AnyObject>> = unsafe { msg_send![&device, newCommandQueue] };
        let queue = queue?;
        let scale = view
            .window()
            .map_or(1.0, |window| window.backingScaleFactor());
        let size = view.bounds().size;
        // As an editor drawn with Metal does, the view keeps a layer of its own, which AppKit
        // backs, and the Metal layer goes over it.
        view.setWantsLayer(true);
        // SAFETY: CAMetalLayer's `new` takes no argument; the setters take the device, a pixel
        // format, a flag, a scale and sizes; the view's layer, which `setWantsLayer` made, takes
        // the Metal layer as a sublayer, on the main thread.
        let layer: Retained<AnyObject> = unsafe {
            let layer: Retained<AnyObject> = msg_send![class!(CAMetalLayer), new];
            let _: () = msg_send![&layer, setDevice: &*device];
            let _: () = msg_send![&layer, setPixelFormat: BGRA8_UNORM];
            let _: () = msg_send![&layer, setOpaque: true];
            let _: () = msg_send![&layer, setContentsScale: scale];
            let _: () = msg_send![&layer, setFrame: view.bounds()];
            let pixels = NSSize::new(size.width * scale, size.height * scale);
            let _: () = msg_send![&layer, setDrawableSize: pixels];
            let own: Option<Retained<AnyObject>> = msg_send![view, layer];
            let _: () = msg_send![&own?, addSublayer: &*layer];
            layer
        };
        Some(MetalLayer {
            layer,
            queue,
            in_flight: Arc::new(AtomicUsize::new(0)),
            red: Cell::new(false),
        })
    }

    /// Presents a frame of the other colour, red or green, unless the frames presented and not
    /// yet shown hold every drawable but the one on screen.
    pub(crate) fn present(&self) {
        // SAFETY: `maximumDrawableCount` is a CAMetalLayer getter with no argument.
        let drawables: usize = unsafe { msg_send![&self.layer, maximumDrawableCount] };
        if self.in_flight.load(Ordering::Acquire) + 1 >= drawables {
            return;
        }
        let red = !self.red.get();
        let colour = ClearColor {
            red: if red { 1.0 } else { 0.0 },
            green: if red { 0.0 } else { 1.0 },
            blue: 0.0,
            alpha: 1.0,
        };
        // SAFETY: the layer's next drawable, a render pass clearing its texture, and a command
        // buffer presenting it, each made and used by the methods Metal declares for them; the
        // presented handler is a block taking the drawable, which Metal copies.
        unsafe {
            let drawable: Option<Retained<AnyObject>> = msg_send![&self.layer, nextDrawable];
            let Some(drawable) = drawable else {
                return;
            };
            self.red.set(red);
            let texture: *mut AnyObject = msg_send![&drawable, texture];
            let pass: Retained<AnyObject> =
                msg_send![class!(MTLRenderPassDescriptor), renderPassDescriptor];
            let attachments: *mut AnyObject = msg_send![&pass, colorAttachments];
            let attachment: *mut AnyObject =
                msg_send![attachments, objectAtIndexedSubscript: 0usize];
            let _: () = msg_send![attachment, setTexture: texture];
            let _: () = msg_send![attachment, setLoadAction: LOAD_CLEAR];
            let _: () = msg_send![attachment, setStoreAction: STORE];
            let _: () = msg_send![attachment, setClearColor: colour];
            let commands: *mut AnyObject = msg_send![&self.queue, commandBuffer];
            let encoder: *mut AnyObject =
                msg_send![commands, renderCommandEncoderWithDescriptor: &*pass];
            let _: () = msg_send![encoder, endEncoding];
            self.in_flight.fetch_add(1, Ordering::AcqRel);
            let in_flight = Arc::clone(&self.in_flight);
            let shown = RcBlock::new(move |_drawable: NonNull<AnyObject>| {
                in_flight.fetch_sub(1, Ordering::AcqRel);
            });
            let _: () = msg_send![&drawable, addPresentedHandler: &*shown];
            let _: () = msg_send![commands, presentDrawable: &*drawable];
            let _: () = msg_send![commands, commit];
            PRESENTED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

//! Audio Unit editors that change their size, from an AUv3 this test registers in its own
//! process. Editors are opened on the main thread, so this test has no harness.

#[cfg(target_os = "macos")]
mod au_unit;

#[cfg(target_os = "macos")]
mod unit {
    use super::au_unit;
    use std::cell::{OnceCell, RefCell};

    use std::rc::Rc;
    use std::sync::Once;

    use block2::{DynBlock, RcBlock};
    use objc2::rc::{Allocated, Retained};
    use objc2::{DefinedClass, MainThreadMarker, define_class, msg_send};
    use objc2_app_kit::{NSView, NSViewController};
    use objc2_audio_toolbox::{
        AUAudioUnit, AUAudioUnitBusArray, AudioComponentDescription,
        AudioComponentInstantiationOptions, kAudioUnitType_Effect,
    };

    use objc2_foundation::{NSError, NSSize};
    use plughost_formats::au::Plugin;
    use plughost_formats::{EditorView, HostedPlugin};

    thread_local! {
        /// The view controller the unit gave out last.
        static CONTROLLER: RefCell<Option<Retained<NSViewController>>> = const { RefCell::new(None) };
    }

    #[derive(Default)]
    struct Ivars {
        inputs: OnceCell<Retained<AUAudioUnitBusArray>>,
        outputs: OnceCell<Retained<AUAudioUnitBusArray>>,
        render: OnceCell<RcBlock<au_unit::InternalRender>>,
    }

    define_class!(
        /// An effect whose editor is a 300 × 200 view.
        #[unsafe(super(AUAudioUnit))]
        #[ivars = Ivars]
        struct ViewUnit;

        impl ViewUnit {
            #[unsafe(method_id(initWithComponentDescription:options:error:))]
            fn init(
                this: Allocated<Self>,
                description: AudioComponentDescription,
                options: AudioComponentInstantiationOptions,
                error: *mut *mut NSError,
            ) -> Option<Retained<Self>> {
                Self::build(this, description, options, error)
            }

            #[unsafe(method_id(inputBusses))]
            fn input_busses(&self) -> Retained<AUAudioUnitBusArray> {
                self.ivars().inputs.get().unwrap().clone()
            }

            #[unsafe(method_id(outputBusses))]
            fn output_busses(&self) -> Retained<AUAudioUnitBusArray> {
                self.ivars().outputs.get().unwrap().clone()
            }

            #[unsafe(method(internalRenderBlock))]
            fn internal_render_block(&self) -> *mut DynBlock<au_unit::InternalRender> {
                let render = self.ivars().render.get_or_init(au_unit::silent_render);
                RcBlock::as_ptr(render)
            }

            #[unsafe(method(requestViewControllerWithCompletionHandler:))]
            fn request_view_controller(&self, handler: &DynBlock<dyn Fn(*mut NSViewController)>) {
                let mtm = MainThreadMarker::new().unwrap();
                let controller = NSViewController::new(mtm);
                let view = NSView::new(mtm);
                view.setFrameSize(NSSize::new(300.0, 200.0));
                controller.setView(&view);
                controller.setPreferredContentSize(NSSize::new(300.0, 200.0));
                handler.call((Retained::as_ptr(&controller).cast_mut(),));
                CONTROLLER.set(Some(controller));
            }
        }
    );

    impl ViewUnit {
        fn build(
            this: Allocated<Self>,
            description: AudioComponentDescription,
            options: AudioComponentInstantiationOptions,
            error: *mut *mut NSError,
        ) -> Option<Retained<Self>> {
            let this = this.set_ivars(Ivars::default());
            // SAFETY: forwards the arguments AudioToolbox passed to the superclass's initializer.
            let this: Option<Retained<Self>> = unsafe {
                msg_send![super(this), initWithComponentDescription: description, options: options, error: error]
            };
            let this = this?;
            let (inputs, outputs) = au_unit::bus_arrays(&this, 1, 1)?;
            let _ = this.ivars().inputs.set(inputs);
            let _ = this.ivars().outputs.set(outputs);
            Some(this)
        }
    }

    /// Registers the unit once and returns its class ID.
    fn class_id() -> String {
        static REGISTER: Once = Once::new();
        REGISTER
            .call_once(|| au_unit::register::<ViewUnit>(kAudioUnitType_Effect, *b"view", "view"));
        au_unit::class_id(kAudioUnitType_Effect, "view")
    }

    fn controller() -> Retained<NSViewController> {
        CONTROLLER.with_borrow(|controller| controller.clone().unwrap())
    }

    pub(crate) fn a_version_3_unit_registered_in_this_process_has_its_editor_here() {
        // SAFETY: the tests load only the repository's fixtures and Apple's own units.
        let plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
        assert!(!plugin.editor_in_extension());
    }

    pub(crate) fn the_window_follows_the_size_the_view_takes() {
        let mtm = MainThreadMarker::new().unwrap();
        // SAFETY: the tests load only the repository's fixtures and Apple's own units.
        let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
        let parent = NSView::new(mtm);
        let requests = Rc::new(RefCell::new(Vec::new()));
        let record = Rc::clone(&requests);
        // SAFETY: `parent` is a live NSView that outlives the editor, and this is the main thread.
        let view = unsafe {
            plugin.open_editor(
                Retained::as_ptr(&parent).cast_mut().cast(),
                Box::new(move |width, height| {
                    record.borrow_mut().push((width, height));
                    true
                }),
            )
        }
        .unwrap();
        assert_eq!(
            view,
            EditorView::Embedded {
                width: 300,
                height: 200
            }
        );
        plugin.idle();
        assert_eq!(*requests.borrow(), []);
        assert_eq!(plugin.editor_size(), Some((300, 200)));

        // A v3 view controller asks for a new size.
        controller().setPreferredContentSize(NSSize::new(500.0, 250.0));
        plugin.idle();
        assert_eq!(*requests.borrow(), [(500, 250)]);
        assert_eq!(controller().view().frame().size, NSSize::new(500.0, 250.0));

        // A view sizes itself; its controller's unchanged preference does not undo that.
        controller().view().setFrameSize(NSSize::new(320.0, 240.0));
        plugin.idle();
        plugin.idle();
        assert_eq!(*requests.borrow(), [(500, 250), (320, 240)]);
        assert_eq!(plugin.editor_size(), Some((320, 240)));

        plugin.close_editor();
        assert_eq!(plugin.editor_size(), None);
        controller().setPreferredContentSize(NSSize::new(600.0, 300.0));
        plugin.idle();
        assert_eq!(requests.borrow().len(), 2);
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    {
        unit::a_version_3_unit_registered_in_this_process_has_its_editor_here();
        unit::the_window_follows_the_size_the_view_takes();
    }
}

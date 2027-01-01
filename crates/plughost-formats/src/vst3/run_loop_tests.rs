use std::cell::{Cell, RefCell};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::ptr::NonNull;
use std::rc::Rc;

use vst3::Steinberg::FUnknown;
use vst3::Steinberg::Linux::IRunLoop;
use vst3::{Class, ComWrapper};

use super::*;

/// Counts its calls, and unregisters itself from `run_loop` at the first when one is given.
#[derive(Default)]
struct Counter {
    calls: Cell<u32>,
    fds: RefCell<Vec<FileDescriptor>>,
    run_loop: RefCell<Option<ComPtr<IRunLoop>>>,
    own_timer: Cell<Option<NonNull<ITimerHandler>>>,
    released: Rc<Cell<bool>>,
}

impl Class for Counter {
    type Interfaces = (ITimerHandler, IEventHandler);
}

impl Drop for Counter {
    fn drop(&mut self) {
        self.released.set(true);
    }
}

impl ITimerHandlerTrait for Counter {
    unsafe fn onTimer(&self) {
        self.calls.set(self.calls.get() + 1);
        if let Some(run_loop) = self.run_loop.borrow_mut().take() {
            let timer = self
                .own_timer
                .get()
                .map_or(std::ptr::null_mut(), NonNull::as_ptr);
            // SAFETY: the handler is this object's own timer interface.
            let result = unsafe { run_loop.unregisterTimer(timer) };
            assert_eq!(result, kResultTrue);
        }
    }
}

impl IEventHandlerTrait for Counter {
    unsafe fn onFDIsSet(&self, fd: FileDescriptor) {
        self.calls.set(self.calls.get() + 1);
        self.fds.borrow_mut().push(fd);
    }
}

/// The run loop of a module of `library`, and the interface plugins find it at by asking the
/// context they were given.
fn module(library: &u8) -> (Arc<RunLoop>, ComPtr<IRunLoop>) {
    let handle = std::ptr::from_ref(library).cast_mut().cast();
    let run_loop = RunLoop::enter(handle);
    let host = ComWrapper::new(HostApplication::new(String::new(), Arc::clone(&run_loop)));
    let interface = host
        .as_com_ref::<FUnknown>()
        .unwrap()
        .cast::<IRunLoop>()
        .unwrap();
    (run_loop, interface)
}

#[test]
fn a_timer_is_called_each_period_until_it_is_unregistered() {
    let (served, run_loop) = module(&0);
    let counter = ComWrapper::new(Counter::default());
    let timer = counter.as_com_ref::<ITimerHandler>().unwrap();
    // SAFETY: the handler is a live local object, and null is the documented invalid argument.
    unsafe {
        assert_eq!(run_loop.registerTimer(timer.as_ptr(), 0), kInvalidArgument);
        assert_eq!(
            run_loop.registerTimer(std::ptr::null_mut(), 10),
            kInvalidArgument
        );
        assert_eq!(run_loop.registerTimer(timer.as_ptr(), 10), kResultTrue);
    }
    let start = Instant::now();
    served.serve(start);
    assert_eq!(counter.calls.get(), 0);
    let due = start + Duration::from_millis(10);
    served.serve(due);
    assert_eq!(counter.calls.get(), 1);
    served.serve(due);
    assert_eq!(counter.calls.get(), 1);
    served.serve(due + Duration::from_millis(10));
    assert_eq!(counter.calls.get(), 2);
    // SAFETY: the handler is a live local object.
    unsafe {
        assert_eq!(run_loop.unregisterTimer(timer.as_ptr()), kResultTrue);
        assert_eq!(run_loop.unregisterTimer(timer.as_ptr()), kResultFalse);
    }
    served.serve(due + Duration::from_secs(1));
    assert_eq!(counter.calls.get(), 2);
}

#[test]
fn a_timer_may_unregister_itself_while_it_is_called() {
    let (served, run_loop) = module(&0);
    let counter = ComWrapper::new(Counter::default());
    let timer = counter.as_com_ref::<ITimerHandler>().unwrap();
    counter.own_timer.set(NonNull::new(timer.as_ptr()));
    *counter.run_loop.borrow_mut() = Some(run_loop.clone());
    // SAFETY: the handler is a live local object.
    let registered = unsafe { run_loop.registerTimer(timer.as_ptr(), 1) };
    assert_eq!(registered, kResultTrue);
    let later = Instant::now() + Duration::from_millis(1);
    served.serve(later);
    served.serve(later + Duration::from_secs(1));
    assert_eq!(counter.calls.get(), 1);
}

#[test]
fn a_descriptor_handler_is_called_while_its_descriptor_is_readable() {
    let (served, run_loop) = module(&0);
    let counter = ComWrapper::new(Counter::default());
    let handler = counter.as_com_ref::<IEventHandler>().unwrap();
    let (reader, mut writer) = std::io::pipe().unwrap();
    let fd = reader.as_raw_fd();
    // SAFETY: the handler is a live local object.
    unsafe {
        assert_eq!(
            run_loop.registerEventHandler(handler.as_ptr(), -1),
            kInvalidArgument
        );
        assert_eq!(
            run_loop.registerEventHandler(handler.as_ptr(), fd),
            kResultTrue
        );
    }
    served.serve(Instant::now());
    assert_eq!(counter.calls.get(), 0);
    writer.write_all(&[0]).unwrap();
    served.serve(Instant::now());
    assert_eq!(*counter.fds.borrow(), [fd]);
    // SAFETY: the handler is a live local object.
    unsafe {
        assert_eq!(
            run_loop.unregisterEventHandler(handler.as_ptr()),
            kResultTrue
        );
    }
    served.serve(Instant::now());
    assert_eq!(counter.calls.get(), 1);
}

#[test]
fn unregistering_a_handler_takes_it_off_every_descriptor() {
    let (served, run_loop) = module(&0);
    let counter = Counter::default();
    let released = Rc::clone(&counter.released);
    let counter = ComWrapper::new(counter);
    let (first, _first_writer) = std::io::pipe().unwrap();
    let (second, mut writer) = std::io::pipe().unwrap();
    let handler = counter.as_com_ref::<IEventHandler>().unwrap().as_ptr();
    // SAFETY: the handler is a live local object.
    unsafe {
        for fd in [first.as_raw_fd(), second.as_raw_fd()] {
            assert_eq!(run_loop.registerEventHandler(handler, fd), kResultTrue);
        }
        assert_eq!(run_loop.unregisterEventHandler(handler), kResultTrue);
        assert_eq!(run_loop.unregisterEventHandler(handler), kResultFalse);
    }
    writer.write_all(&[0]).unwrap();
    served.serve(Instant::now());
    assert_eq!(counter.calls.get(), 0);
    drop(counter);
    assert!(released.get());
}

#[test]
fn the_last_module_to_leave_releases_every_registered_handler() {
    let (served, run_loop) = module(&0);
    let counter = Counter::default();
    let released = Rc::clone(&counter.released);
    let counter = ComWrapper::new(counter);
    let (reader, _writer) = std::io::pipe().unwrap();
    // SAFETY: the handlers are a live local object.
    unsafe {
        let timer = counter.as_com_ref::<ITimerHandler>().unwrap();
        assert_eq!(run_loop.registerTimer(timer.as_ptr(), 10), kResultTrue);
        let handler = counter.as_com_ref::<IEventHandler>().unwrap();
        let fd = reader.as_raw_fd();
        assert_eq!(
            run_loop.registerEventHandler(handler.as_ptr(), fd),
            kResultTrue
        );
    }
    drop(counter);
    assert!(!released.get());
    served.leave();
    assert!(released.get());
}

#[test]
fn the_modules_of_a_library_share_their_run_loop() {
    let library = 0;
    let (first, first_context) = module(&library);
    // The library was loaded again and keeps the context it was given last, for the plugins of the
    // first module too.
    let (second, last_context) = module(&library);
    let counter = ComWrapper::new(Counter::default());
    let handler = counter.as_com_ref::<IEventHandler>().unwrap().as_ptr();
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(&[0]).unwrap();
    // It takes its handler from one context to the other by registering it there first.
    // SAFETY: the handler is a live local object.
    unsafe {
        for run_loop in [&first_context, &last_context] {
            assert_eq!(
                run_loop.registerEventHandler(handler, reader.as_raw_fd()),
                kResultTrue
            );
        }
        assert_eq!(first_context.unregisterEventHandler(handler), kResultTrue);
    }
    assert!(first.is_shared());
    second.leave();
    assert!(!first.is_shared());
    first.serve(Instant::now());
    assert_eq!(counter.calls.get(), 1);
    // SAFETY: the handler is a live local object.
    unsafe {
        assert_eq!(first_context.unregisterEventHandler(handler), kResultTrue);
    }
    first.serve(Instant::now());
    assert_eq!(counter.calls.get(), 1);
}

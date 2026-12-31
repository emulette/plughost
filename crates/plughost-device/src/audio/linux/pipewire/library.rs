//! libpipewire, opened when it is first needed and never closed: linked, it would keep every
//! program from starting where it is missing. Declared here are the functions and the C types that
//! this backend uses, as the headers of 1.0 and newer have them.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::mem::offset_of;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

/// The oldest library and server this backend was made for.
pub(super) const OLDEST: Version = (1, 0, 0);
/// The first library whose `client.conf` asks for realtime scheduling, for which the ones before
/// have `client-rt.conf`.
const ONE_CLIENT_CONFIG: Version = (1, 3, 81);

/// The ID of the core among the objects of a connection.
pub(super) const CORE: u32 = 0;
/// `PW_ID_ANY`.
pub(super) const ANY: u32 = u32::MAX;

pub(super) const CLIENT: &CStr = c"PipeWire:Interface:Client";
pub(super) const NODE: &CStr = c"PipeWire:Interface:Node";
pub(super) const PORT: &CStr = c"PipeWire:Interface:Port";
pub(super) const LINK: &CStr = c"PipeWire:Interface:Link";
pub(super) const METADATA: &CStr = c"PipeWire:Interface:Metadata";
/// The version of the interface of the registry, the metadata, the nodes and the links.
const INTERFACE_VERSION: u32 = 3;

pub(super) const PARAM_FORMAT: u32 = 4;
pub(super) const PARAM_LATENCY: u32 = 15;
pub(super) const STATE_ERROR: c_int = -1;
pub(super) const STATE_UNCONNECTED: c_int = 0;

pub(super) const AUTOCONNECT: c_int = 1 << 0;
pub(super) const MAP_BUFFERS: c_int = 1 << 2;
pub(super) const RT_PROCESS: c_int = 1 << 4;
pub(super) const TRIGGER: c_int = 1 << 9;
pub(super) const ASYNC: c_int = 1 << 10;

/// Declares types that are only pointed to.
macro_rules! opaque {
    ($($name:ident)*) => {
        $(#[repr(C)]
        pub(super) struct $name {
            _opaque: [u8; 0],
        })*
    };
}

opaque! { ThreadLoop Loop Context Core Registry Proxy Properties Stream }

/// `struct spa_hook`, a listener's place in the list of an object, which the library writes.
#[repr(C)]
pub(super) struct Hook {
    _library: [*mut c_void; 6],
}

const _: () = assert!(size_of::<Hook>() == 48);

impl Hook {
    /// One in no list.
    pub(super) const fn new() -> Hook {
        Hook {
            _library: [null_mut(); 6],
        }
    }
}

/// `struct spa_dict_item`.
#[repr(C)]
pub(super) struct DictItem {
    pub key: *const c_char,
    pub value: *const c_char,
}

/// `struct spa_dict`.
#[repr(C)]
pub(super) struct Dict {
    pub flags: u32,
    pub items_count: u32,
    pub items: *const DictItem,
}

const _: () = assert!(size_of::<DictItem>() == 16 && size_of::<Dict>() == 16);

impl Dict {
    /// The value of `key`, if it is there and UTF-8.
    ///
    /// # Safety
    ///
    /// `dict` is null or points to a dictionary that is valid for `'a`.
    pub(super) unsafe fn get<'a>(dict: *const Dict, key: &CStr) -> Option<&'a str> {
        // SAFETY: by this function's contract.
        let dict = unsafe { dict.as_ref() }?;
        if dict.items.is_null() {
            return None;
        }
        // SAFETY: a dictionary has as many items as it says.
        let items = unsafe { std::slice::from_raw_parts(dict.items, dict.items_count as usize) };
        // SAFETY: the keys and the values are null or strings.
        let item = (items.iter()).find(|item| unsafe { is(item.key, key) })?;
        // SAFETY: as above.
        unsafe { text(item.value) }
    }
}

/// Whether `string` is `expected`.
///
/// # Safety
///
/// `string` is null or a string.
pub(super) unsafe fn is(string: *const c_char, expected: &CStr) -> bool {
    // SAFETY: by this function's contract.
    !string.is_null() && unsafe { CStr::from_ptr(string) } == expected
}

/// The text of `string`, if it is one and UTF-8.
///
/// # Safety
///
/// `string` is null or a string that is valid for `'a`.
pub(super) unsafe fn text<'a>(string: *const c_char) -> Option<&'a str> {
    if string.is_null() {
        return None;
    }
    // SAFETY: by this function's contract.
    unsafe { CStr::from_ptr(string) }.to_str().ok()
}

/// `struct spa_interface`, which every object with methods begins with.
#[repr(C)]
struct Interface {
    kind: *const c_char,
    version: u32,
    methods: *const c_void,
    object: *mut c_void,
}

const _: () = assert!(size_of::<Interface>() == 32 && offset_of!(Interface, methods) == 16);

/// The one method that all the tables of methods begin with.
#[repr(C)]
struct Listen {
    version: u32,
    add_listener:
        Option<unsafe extern "C" fn(*mut c_void, *mut Hook, *const c_void, *mut c_void) -> c_int>,
}

/// `struct pw_core_methods`.
#[repr(C)]
struct CoreMethods {
    listen: Listen,
    hello: Unused,
    sync: Option<unsafe extern "C" fn(*mut c_void, u32, c_int) -> c_int>,
    pong: Unused,
    error: Unused,
    get_registry: Option<unsafe extern "C" fn(*mut c_void, u32, usize) -> *mut Registry>,
    create_object: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const c_char,
            u32,
            *const Dict,
            usize,
        ) -> *mut c_void,
    >,
}

const _: () = assert!(
    offset_of!(Listen, add_listener) == 8
        && offset_of!(CoreMethods, sync) == 24
        && offset_of!(CoreMethods, get_registry) == 48
        && offset_of!(CoreMethods, create_object) == 56
);

/// `struct pw_registry_methods`.
#[repr(C)]
struct RegistryMethods {
    listen: Listen,
    bind: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_char, u32, usize) -> *mut c_void>,
}

const _: () = assert!(offset_of!(RegistryMethods, bind) == 16);

/// `struct pw_metadata_methods`.
#[repr(C)]
struct MetadataMethods {
    listen: Listen,
    set_property: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            *const c_char,
            *const c_char,
            *const c_char,
        ) -> c_int,
    >,
}

const _: () = assert!(offset_of!(MetadataMethods, set_property) == 16);

/// The place of a method that is not called, or of an event that is not listened to.
pub(super) type Unused = Option<unsafe extern "C" fn()>;

/// `struct pw_core_info`, as far as it is read.
#[repr(C)]
pub(super) struct CoreInfo {
    _ids: [u32; 2],
    _names: [*const c_char; 2],
    pub version: *const c_char,
}

const _: () = assert!(offset_of!(CoreInfo, version) == 24);

/// `struct pw_core_events` of version 0.
#[repr(C)]
pub(super) struct CoreEvents {
    pub version: u32,
    pub info: Option<unsafe extern "C" fn(*mut c_void, *const CoreInfo)>,
    pub done: Option<unsafe extern "C" fn(*mut c_void, u32, c_int)>,
    pub ping: Unused,
    pub error: Option<unsafe extern "C" fn(*mut c_void, u32, c_int, c_int, *const c_char)>,
    pub others: [Unused; 4],
}

const _: () = assert!(size_of::<CoreEvents>() == 72 && offset_of!(CoreEvents, error) == 32);

/// `struct pw_registry_events`.
#[repr(C)]
pub(super) struct RegistryEvents {
    pub version: u32,
    pub global:
        Option<unsafe extern "C" fn(*mut c_void, u32, u32, *const c_char, u32, *const Dict)>,
    pub global_remove: Option<unsafe extern "C" fn(*mut c_void, u32)>,
}

const _: () = assert!(size_of::<RegistryEvents>() == 24);

/// `struct pw_metadata_events`.
#[repr(C)]
pub(super) struct MetadataEvents {
    pub version: u32,
    pub property: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            *const c_char,
            *const c_char,
            *const c_char,
        ) -> c_int,
    >,
}

const _: () = assert!(size_of::<MetadataEvents>() == 16);

/// `struct pw_node_info`, as far as it is read.
#[repr(C)]
pub(super) struct NodeInfo {
    pub id: u32,
    _ports_most: [u32; 2],
    /// What of this is new.
    pub changes: u64,
    _ports: [u32; 2],
    _state: c_int,
    _error: *const c_char,
    pub properties: *const Dict,
}

/// The bit of [`NodeInfo::changes`] for the properties.
pub(super) const CHANGED_PROPERTIES: u64 = 1 << 3;

const _: () =
    assert!(offset_of!(NodeInfo, changes) == 16 && offset_of!(NodeInfo, properties) == 48);

/// `struct pw_node_events`.
#[repr(C)]
pub(super) struct NodeEvents {
    pub version: u32,
    pub info: Option<unsafe extern "C" fn(*mut c_void, *const NodeInfo)>,
    pub param: Unused,
}

const _: () = assert!(size_of::<NodeEvents>() == 24 && offset_of!(NodeEvents, info) == 8);

/// `struct pw_stream_events` of version 0.
#[repr(C)]
pub(super) struct StreamEvents {
    pub version: u32,
    pub destroy: Unused,
    pub state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    pub control_info: Unused,
    pub io_changed: Unused,
    pub param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    pub add_buffer: Unused,
    pub remove_buffer: Unused,
    pub process: Option<unsafe extern "C" fn(*mut c_void)>,
    pub drained: Unused,
}

const _: () = assert!(
    size_of::<StreamEvents>() == 80
        && offset_of!(StreamEvents, state_changed) == 16
        && offset_of!(StreamEvents, param_changed) == 40
        && offset_of!(StreamEvents, process) == 64
);

/// `struct spa_chunk`: what of a [`Data`] is there.
#[repr(C)]
pub(super) struct Chunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

/// `struct spa_data`: the memory of one channel.
#[repr(C)]
pub(super) struct Data {
    _memory: [u32; 5],
    pub most: u32,
    pub data: *mut c_void,
    pub chunk: *mut Chunk,
}

/// `struct spa_buffer`.
#[repr(C)]
pub(super) struct Buffer {
    _metas_count: u32,
    pub datas_count: u32,
    _metas: *mut c_void,
    pub datas: *mut Data,
}

const _: () = assert!(
    size_of::<Chunk>() == 16
        && size_of::<Data>() == 40
        && offset_of!(Data, most) == 20
        && offset_of!(Data, data) == 24
        && size_of::<Buffer>() == 24
        && offset_of!(Buffer, datas) == 16
);

/// `struct pw_buffer`, up to what 1.0.0 has.
#[repr(C)]
pub(super) struct StreamBuffer {
    pub buffer: *mut Buffer,
    _user_data: *mut c_void,
    pub size: u64,
    pub requested: u64,
}

const _: () = assert!(size_of::<StreamBuffer>() == 32 && offset_of!(StreamBuffer, size) == 16);

/// `struct pw_time`. A library that knows fewer of its fields leaves the last as they are.
#[repr(C)]
#[derive(Default)]
pub(super) struct Time {
    /// When the cycle started, in nanoseconds of the monotonic clock.
    pub now: i64,
    /// What a tick is, as a fraction of a second.
    pub rate: [u32; 2],
    pub ticks: u64,
    /// Ticks to the device's connector, below 0 where a person set it so.
    pub delay: i64,
    _rest: [u64; 4],
}

const _: () = assert!(
    size_of::<Time>() == 64 && offset_of!(Time, ticks) == 16 && offset_of!(Time, delay) == 24
);

/// Declares [`Functions`], and how they are found in the library.
macro_rules! functions {
    ($($name:ident: fn($($argument:ty),*) $(-> $result:ty)?;)*) => {
        /// The functions of the library that are used, by their names.
        pub(super) struct Functions {
            $(pub $name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)*
        }

        impl Functions {
            /// # Safety
            ///
            /// The library is libpipewire, whose functions have the types declared here. They are
            /// called only while it is open.
            unsafe fn find(library: &libloading::Library) -> Result<Functions, libloading::Error> {
                Ok(Functions {
                    // SAFETY: by this function's contract.
                    $($name: *unsafe { library.get(stringify!($name)) }?,)*
                })
            }
        }
    };
}

functions! {
    pw_init: fn(*mut c_int, *mut *mut *mut c_char);
    pw_get_library_version: fn() -> *const c_char;
    pw_thread_loop_new: fn(*const c_char, *const Dict) -> *mut ThreadLoop;
    pw_thread_loop_destroy: fn(*mut ThreadLoop);
    pw_thread_loop_get_loop: fn(*mut ThreadLoop) -> *mut Loop;
    pw_thread_loop_start: fn(*mut ThreadLoop) -> c_int;
    pw_thread_loop_stop: fn(*mut ThreadLoop);
    pw_thread_loop_lock: fn(*mut ThreadLoop);
    pw_thread_loop_unlock: fn(*mut ThreadLoop);
    pw_context_new: fn(*mut Loop, *mut Properties, usize) -> *mut Context;
    pw_context_destroy: fn(*mut Context);
    pw_context_connect: fn(*mut Context, *mut Properties, usize) -> *mut Core;
    pw_core_disconnect: fn(*mut Core) -> c_int;
    pw_core_get_client: fn(*mut Core) -> *mut Proxy;
    pw_proxy_destroy: fn(*mut Proxy);
    pw_proxy_get_bound_id: fn(*mut Proxy) -> u32;
    pw_properties_new_dict: fn(*const Dict) -> *mut Properties;
    pw_properties_new_string: fn(*const c_char) -> *mut Properties;
    pw_properties_get: fn(*const Properties, *const c_char) -> *const c_char;
    pw_properties_free: fn(*mut Properties);
    pw_stream_new: fn(*mut Core, *const c_char, *mut Properties) -> *mut Stream;
    pw_stream_destroy: fn(*mut Stream);
    pw_stream_add_listener: fn(*mut Stream, *mut Hook, *const StreamEvents, *mut c_void);
    pw_stream_connect: fn(*mut Stream, c_int, u32, c_int, *mut *const c_void, u32) -> c_int;
    pw_stream_get_node_id: fn(*mut Stream) -> u32;
    pw_stream_get_time_n: fn(*mut Stream, *mut Time, usize) -> c_int;
    pw_stream_dequeue_buffer: fn(*mut Stream) -> *mut StreamBuffer;
    pw_stream_queue_buffer: fn(*mut Stream, *mut StreamBuffer) -> c_int;
    pw_stream_trigger_process: fn(*mut Stream) -> c_int;
}

/// The library, open and initialized.
pub(super) struct Library {
    pub functions: Functions,
    version: Version,
    /// Kept open: its threads and what it left in the process run its code.
    _library: libloading::Library,
}

/// The library, if the system has one that is new enough.
pub(super) fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY.get_or_init(Library::open).as_ref()
}

impl Library {
    fn open() -> Option<Library> {
        // SAFETY: the library runs nothing of its own as it is opened.
        let library = unsafe { libloading::Library::new("libpipewire-0.3.so.0") }.ok()?;
        // SAFETY: the name is that of libpipewire's ABI, whose functions are declared above, and it
        // stays open beside them.
        let functions = unsafe { Functions::find(&library) }.ok()?;
        // SAFETY: gives a constant string of the library.
        let version = unsafe { text((functions.pw_get_library_version)()) };
        let version = version.and_then(version_of).filter(|new| *new >= OLDEST)?;
        // SAFETY: takes no arguments of the command line, which it need not have.
        unsafe { (functions.pw_init)(null_mut(), null_mut()) };
        Some(Library {
            functions,
            version,
            _library: library,
        })
    }

    /// The configuration that gives the thread which calls the streams realtime scheduling, where
    /// the library's usual one does not.
    pub(super) fn realtime_config(&self) -> Option<&'static CStr> {
        (self.version < ONE_CLIENT_CONFIG).then_some(c"client-rt.conf")
    }

    /// New properties of the library, null when it has no memory.
    pub(super) fn properties(&self, entries: &[(&CStr, &CStr)]) -> *mut Properties {
        // SAFETY: the dictionary and its strings are valid during the call, which copies them.
        with_dict(entries, |dict| unsafe {
            (self.functions.pw_properties_new_dict)(dict)
        })
    }
}

/// Calls `call` with a dictionary of `entries`, which is valid during the call.
fn with_dict<T>(entries: &[(&CStr, &CStr)], call: impl FnOnce(*const Dict) -> T) -> T {
    let items: Vec<DictItem> = (entries.iter())
        .map(|(key, value)| DictItem {
            key: key.as_ptr(),
            value: value.as_ptr(),
        })
        .collect();
    let dict = Dict {
        flags: 0,
        items_count: items.len() as u32,
        items: items.as_ptr(),
    };
    call(&raw const dict)
}

type Version = (u32, u32, u32);

/// The version written as `text`, which may go on after its three numbers.
pub(super) fn version_of(text: &str) -> Option<Version> {
    let mut numbers =
        (text.split(|letter: char| !letter.is_ascii_digit())).map(|number| number.parse().ok());
    Some((numbers.next()??, numbers.next()??, numbers.next()??))
}

/// The methods of `object`, and what they take as their first argument.
///
/// # Safety
///
/// `object` begins with an interface whose table of methods is an `M`.
unsafe fn methods<'a, M, T>(object: *mut T) -> (&'a M, *mut c_void) {
    // SAFETY: by this function's contract.
    unsafe {
        let interface = &*object.cast::<Interface>();
        (&*interface.methods.cast::<M>(), interface.object)
    }
}

/// Has `object` call `events`, each with `data`, until the object is destroyed.
///
/// # Safety
///
/// `object` is a core, a registry, a metadata or a node and `events` its events, which stay valid as
/// long as the object, as do `hook`, in no list yet, and `data`. The loop is locked.
pub(super) unsafe fn listen<T, E>(
    object: *mut T,
    hook: *mut Hook,
    events: &'static E,
    data: *mut c_void,
) {
    // SAFETY: by this function's contract; all their tables begin with this method.
    unsafe {
        let (methods, object) = methods::<Listen, T>(object);
        if let Some(add_listener) = methods.add_listener {
            add_listener(object, hook, std::ptr::from_ref(events).cast(), data);
        }
    }
}

/// Asks the server for a `done` event after everything asked before, and returns the number that
/// it will have.
///
/// # Safety
///
/// `core` is connected and its loop is locked.
pub(super) unsafe fn sync(core: *mut Core) -> c_int {
    // SAFETY: by this function's contract.
    unsafe {
        let (methods, object) = methods::<CoreMethods, _>(core);
        methods.sync.map_or(0, |sync| sync(object, CORE, 0))
    }
}

/// The registry of the server, which goes with `core`; null when it cannot be had.
///
/// # Safety
///
/// As for [`sync`].
pub(super) unsafe fn registry(core: *mut Core) -> *mut Registry {
    // SAFETY: by this function's contract.
    unsafe {
        let (methods, object) = methods::<CoreMethods, _>(core);
        (methods.get_registry).map_or(null_mut(), |get| get(object, INTERFACE_VERSION, 0))
    }
}

/// The global `id`, which is of `kind`, a metadata or a node; null when it cannot be had.
///
/// # Safety
///
/// `registry` is one of a connected core whose loop is locked.
pub(super) unsafe fn bind(registry: *mut Registry, id: u32, kind: &CStr) -> *mut Proxy {
    // SAFETY: by this function's contract.
    unsafe {
        let (methods, object) = methods::<RegistryMethods, _>(registry);
        (methods.bind).map_or(null_mut(), |bind| {
            bind(object, id, kind.as_ptr(), INTERFACE_VERSION, 0).cast()
        })
    }
}

/// Links the port `output` to the port `input`, by their global IDs, for as long as the proxy is
/// there; null when it cannot be had. A link that the server refuses leaves a proxy of nothing.
///
/// # Safety
///
/// As for [`sync`].
pub(super) unsafe fn link(core: *mut Core, output: u32, input: u32) -> *mut Proxy {
    // Of numbers, which hold no zero.
    let number = |id: u32| CString::new(id.to_string()).unwrap_or_default();
    let (output, input) = (number(output), number(input));
    let ports = [
        (c"link.output.port", &*output),
        (c"link.input.port", &*input),
    ];
    // SAFETY: by this function's contract; the strings and the dictionary are valid during the
    // call, which copies them.
    unsafe {
        let (methods, object) = methods::<CoreMethods, _>(core);
        (methods.create_object).map_or(null_mut(), |create| {
            with_dict(&ports, |ports| {
                let (factory, kind) = (c"link-factory".as_ptr(), LINK.as_ptr());
                create(object, factory, kind, INTERFACE_VERSION, ports, 0).cast()
            })
        })
    }
}

/// Sets `key` of the global `subject` to `value`, which is of the type `kind`, or deletes it. What
/// is not allowed or not possible any more does nothing.
///
/// # Safety
///
/// `metadata` is one that [`bind`] gave, and its loop is locked.
pub(super) unsafe fn set_property(
    metadata: *mut Proxy,
    subject: u32,
    key: &CStr,
    kind: Option<&CStr>,
    value: Option<&CStr>,
) {
    let (kind, value) = (
        kind.map_or(null(), CStr::as_ptr),
        value.map_or(null(), CStr::as_ptr),
    );
    // SAFETY: by this function's contract; the strings are null or valid during the call.
    unsafe {
        let (methods, object) = methods::<MetadataMethods, _>(metadata);
        if let Some(set_property) = methods.set_property {
            set_property(object, subject, key.as_ptr(), kind, value);
        }
    }
}

/// The value of `key` in `json`, an object of strings.
pub(super) fn json_value(library: &Library, json: &CStr, key: &CStr) -> Option<String> {
    let functions = &library.functions;
    // SAFETY: the strings are valid during the calls, and the properties, which are null or valid,
    // until they are freed, after their value was copied.
    unsafe {
        let properties = (functions.pw_properties_new_string)(json.as_ptr());
        if properties.is_null() {
            return None;
        }
        let value = (functions.pw_properties_get)(properties, key.as_ptr());
        let value = text(value).map(str::to_owned);
        (functions.pw_properties_free)(properties);
        value
    }
}

/// No parameters.
pub(super) const NO_PROPERTIES: *mut Properties = null_mut();
/// No dictionary.
pub(super) const NO_DICT: *const Dict = null();

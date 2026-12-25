//! A connection to the PipeWire server, and what its registry tells of the audio devices.

use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io;
use std::ptr::null_mut;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustix::io::Errno;

use super::library::{
    self, CHANGED_PROPERTIES, CORE, Context, Core, CoreEvents, CoreInfo, Dict, Hook, Library,
    MetadataEvents, NO_DICT, NO_PROPERTIES, NodeEvents, NodeInfo, OLDEST, Proxy, Registry,
    RegistryEvents, ThreadLoop,
};
use super::pod;
use crate::AudioError;
use crate::audio::Direction;
use crate::audio::device::{DeviceChoice, DeviceId, DeviceInfo};

/// How long the server may take to tell what it has.
const ANSWERS: Duration = Duration::from_secs(2);

const EPIPE: i32 = Errno::PIPE.raw_os_error();

/// The code of a call that gave null.
fn last_error() -> AudioError {
    AudioError::System(io::Error::last_os_error().raw_os_error().unwrap_or(0))
}

/// The directions that a node of a `media.class` is a device of.
fn directions(class: &str) -> Option<&'static [Direction]> {
    match class {
        "Audio/Sink" => Some(&[Direction::Output]),
        "Audio/Source" | "Audio/Source/Virtual" => Some(&[Direction::Input]),
        "Audio/Duplex" => Some(&[Direction::Input, Direction::Output]),
        _ => None,
    }
}

/// An audio device, by what its global tells.
pub(super) struct Node {
    /// Its number, which no other object of the server has or had.
    pub serial: u64,
    name: String,
    title: Option<String>,
    directions: &'static [Direction],
}

/// A channel of a node.
struct Port {
    node: u32,
    /// Its place among the ports of its direction.
    index: u32,
    direction: Direction,
    position: u32,
    /// Whether it gives what goes into the node.
    monitor: bool,
}

/// What the session's settings say of the graph's cycles. Until they are read they are those of a
/// server without a configuration; one that is taken away keeps its last value.
#[derive(Clone, Copy, Debug)]
pub(super) struct Settings {
    /// Frames a second where nothing asks for others, which the frames below are of.
    pub rate: u32,
    /// The rate everything runs at, unless 0.
    pub forced_rate: u32,
    /// Frames of a cycle where nothing asks for others, and the least and the most of them.
    pub quantum: u32,
    pub least_quantum: u32,
    pub most_quantum: u32,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            rate: 48_000,
            forced_rate: 0,
            quantum: 1024,
            least_quantum: 32,
            most_quantum: 2048,
        }
    }
}

impl Settings {
    /// The rate the graph runs at where nothing asks for another.
    pub(super) fn sample_rate(&self) -> u32 {
        match self.forced_rate {
            0 => self.rate,
            rate => rate,
        }
    }

    fn set(&mut self, key: &str, value: Option<&str>) {
        let Some(value) = value.and_then(|value| value.parse().ok()) else {
            return;
        };
        let place = match key {
            "clock.force-rate" => {
                self.forced_rate = value;
                return;
            }
            "clock.rate" => &mut self.rate,
            "clock.quantum" => &mut self.quantum,
            "clock.min-quantum" => &mut self.least_quantum,
            "clock.max-quantum" => &mut self.most_quantum,
            _ => return,
        };
        // None of the others can be 0.
        if value > 0 {
            *place = value;
        }
    }
}

/// What the server has told so far.
#[derive(Default)]
pub(super) struct Graph {
    /// The audio devices by their global IDs, the order of which is the system's.
    nodes: BTreeMap<u32, Node>,
    ports: BTreeMap<u32, Port>,
    /// The node that each link takes audio from and the one that it gives it to.
    links: BTreeMap<u32, (u32, u32)>,
    /// The link groups of all nodes that have one, programs' streams too: what goes into a node
    /// comes out of the others of its group. Only told to a connection for streams.
    link_groups: BTreeMap<u32, String>,
    pub settings: Settings,
    /// The names of the nodes that are the defaults.
    default_output: Option<String>,
    default_input: Option<String>,
    /// Whether the server is one this backend was made for.
    supported: bool,
    /// The number of the last question answered.
    answered: Option<c_int>,
    /// The last error the server told, as an `errno`.
    pub error: Option<i32>,
    /// The connection is gone.
    pub lost: bool,
}

impl Graph {
    pub(super) fn node(&self, id: u32) -> Option<&Node> {
        self.nodes.get(&id)
    }

    /// The name of the default device of `direction`.
    pub(super) fn default(&self, direction: Direction) -> Option<&str> {
        match direction {
            Direction::Input => self.default_input.as_deref(),
            Direction::Output => self.default_output.as_deref(),
        }
    }

    /// The positions of the channels that the node `id` has in `direction`, in their order. For the
    /// input of a source or duplex device: those of a virtual one are monitors, and nothing else.
    pub(super) fn channels(&self, id: u32, direction: Direction) -> Vec<u32> {
        let mut ports: Vec<_> = (self.ports.values())
            .filter(|port| port.node == id && port.direction == direction)
            .collect();
        if ports.iter().any(|port| !port.monitor) {
            ports.retain(|port| !port.monitor);
        }
        ports.sort_by_key(|port| port.index);
        ports.iter().map(|port| port.position).collect()
    }

    /// The ID of the node that `choice` is in `direction`, with the positions of its channels.
    pub(super) fn find(
        &self,
        choice: &DeviceChoice,
        direction: Direction,
    ) -> Result<(u32, Vec<u32>), AudioError> {
        let name = match choice {
            DeviceChoice::Default => self.default(direction),
            DeviceChoice::Id(id) => Some(id.as_str()),
            DeviceChoice::SystemSound { .. } => None,
        };
        (self.nodes.iter())
            .filter(|(_, node)| Some(node.name.as_str()) == name)
            .map(|(id, node)| {
                let has = node.directions.contains(&direction);
                (*id, has.then(|| self.channels(*id, direction)))
            })
            .find_map(|(id, channels)| Some((id, channels.filter(|has| !has.is_empty())?)))
            .ok_or(AudioError::NoDevice)
    }

    /// Whether what is played on the node `from` can come out of the node `to` within the same
    /// cycle, as with the two ends of a cable or of an echo canceller.
    pub(super) fn feeds(&self, from: u32, to: u32) -> bool {
        let mut reached = BTreeSet::from([from]);
        let mut left = vec![from];
        while let Some(node) = left.pop() {
            if node == to {
                return true;
            }
            let linked = (self.links.values())
                .filter(|(output, _)| *output == node)
                .map(|(_, input)| *input);
            let group = self.link_groups.get(&node);
            let grouped = (self.link_groups.iter())
                .filter(|(_, other)| Some(*other) == group)
                .map(|(id, _)| *id);
            left.extend(linked.chain(grouped).filter(|next| reached.insert(*next)));
        }
        false
    }

    /// The devices that have channels.
    pub(super) fn devices(&self) -> Vec<DeviceInfo> {
        let devices = self.nodes.iter().map(|(id, node)| {
            let channels = |direction| match node.directions.contains(&direction) {
                true => self.channels(*id, direction).len(),
                false => 0,
            };
            let is_default = |direction| self.default(direction) == Some(node.name.as_str());
            let (inputs, outputs) = (channels(Direction::Input), channels(Direction::Output));
            DeviceInfo {
                id: DeviceId::new(node.name.as_str()),
                name: node.title.as_ref().unwrap_or(&node.name).clone(),
                inputs,
                outputs,
                sample_rate: f64::from(self.settings.sample_rate()),
                // The default source may be the monitor of a sink, which is no input here.
                default_input: inputs > 0 && is_default(Direction::Input),
                default_output: outputs > 0 && is_default(Direction::Output),
            }
        });
        devices
            .filter(|device| device.inputs > 0 || device.outputs > 0)
            .collect()
    }

    fn add_node(&mut self, id: u32, get: impl Fn(&CStr) -> Option<String>) -> Option<()> {
        let node = Node {
            directions: directions(&get(c"media.class")?)?,
            serial: get(c"object.serial")?.parse().ok()?,
            name: get(c"node.name")?,
            title: get(c"node.description").or_else(|| get(c"node.nick")),
        };
        self.nodes.insert(id, node);
        Some(())
    }

    fn add_port(&mut self, id: u32, get: impl Fn(&CStr) -> Option<String>) -> Option<()> {
        let port = Port {
            node: get(c"node.id")?.parse().ok()?,
            index: get(c"port.id")?.parse().ok()?,
            // Seen from the node: a sink has inputs.
            direction: match get(c"port.direction")?.as_str() {
                "in" => Direction::Output,
                "out" => Direction::Input,
                _ => return None,
            },
            position: get(c"audio.channel").map_or(0, |name| pod::position(&name)),
            monitor: get(c"port.monitor").as_deref() == Some("true"),
        };
        self.ports.insert(id, port);
        Some(())
    }

    fn add_link(&mut self, id: u32, get: impl Fn(&CStr) -> Option<String>) -> Option<()> {
        let output = get(c"link.output.node")?.parse().ok()?;
        let input = get(c"link.input.node")?.parse().ok()?;
        self.links.insert(id, (output, input));
        Some(())
    }
}

/// What is told of each change of the graph, on the loop's thread. It calls nothing of the library.
type Watch = Box<dyn FnMut(&Graph) + Send>;

#[derive(Default)]
struct Told {
    graph: Graph,
    watch: Option<Watch>,
}

/// A global that is listened to, a metadata or a node.
struct Bound {
    proxy: *mut Proxy,
    /// The name of a metadata.
    metadata: Option<String>,
    /// The library has its address until the proxy is destroyed.
    _hook: Box<UnsafeCell<Hook>>,
}

/// What the loop's callbacks work with. All but `told` is only touched where the loop is locked, as
/// it is for its callbacks.
struct Listener {
    library: &'static Library,
    /// Whether the connection is for streams, for which the nodes are listened to.
    streams: bool,
    registry: Cell<*mut Registry>,
    core_hook: UnsafeCell<Hook>,
    registry_hook: UnsafeCell<Hook>,
    /// By their global IDs. Not borrowed during a call into the library.
    bound: RefCell<BTreeMap<u32, Bound>>,
    /// Never locked during a call into the library, which may make one of the callbacks at once.
    told: Mutex<Told>,
    changed: Condvar,
}

// SAFETY: the cells are only used, and the hooks only written by the library, where the loop is
// locked, which one thread at a time has; the objects they point to belong to no thread.
unsafe impl Send for Listener {}
// SAFETY: as above.
unsafe impl Sync for Listener {}

impl Listener {
    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the graph and tells of it.
    fn update<T>(&self, change: impl FnOnce(&mut Graph) -> T) {
        let mut told = self.told();
        let Told { graph, watch } = &mut *told;
        change(graph);
        if let Some(watch) = watch {
            watch(graph);
        }
        drop(told);
        self.changed.notify_all();
    }

    /// Listens to the global `id`, a node or the metadata named `metadata`.
    ///
    /// # Safety
    ///
    /// The global is of `kind`, whose events `events` are. The registry is there and its loop locked.
    unsafe fn bind<E>(&self, id: u32, kind: &CStr, metadata: Option<String>, events: &'static E) {
        let hook = Box::new(UnsafeCell::new(Hook::new()));
        // SAFETY: by this function's contract. The hook is in no list and stays until the proxy is
        // destroyed, and the listener until the core is gone.
        let proxy = unsafe {
            let proxy = library::bind(self.registry.get(), id, kind);
            if proxy.is_null() {
                return;
            }
            library::listen(proxy, hook.get(), events, self.data());
            proxy
        };
        let bound = Bound {
            proxy,
            metadata,
            _hook: hook,
        };
        self.bound.borrow_mut().insert(id, bound);
    }

    /// What the library gives the callbacks.
    fn data(&self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }
}

/// A connection to the server, whose events a thread of the library takes. Dropping it ends both.
pub(in crate::audio::linux) struct Connection {
    pub(super) library: &'static Library,
    thread: *mut ThreadLoop,
    /// Null until it is made.
    context: *mut Context,
    /// Null until it is connected.
    core: Cell<*mut Core>,
    /// Outlives the core, which has its address.
    listener: Arc<Listener>,
}

// SAFETY: the library's objects belong to no thread: any may call them while it holds the loop's
// lock, as every call here does, but for those that end the loop, which only the last owner makes.
unsafe impl Send for Connection {}

/// The loop of a connection, locked: none of its callbacks runs until this is dropped.
pub(super) struct Locked<'a>(&'a Connection);

impl Locked<'_> {
    pub(super) fn core(&self) -> *mut Core {
        self.0.core.get()
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: the loop is there as long as the connection, and this locked it.
        unsafe { (self.0.library.functions.pw_thread_loop_unlock)(self.0.thread) };
    }
}

impl Connection {
    /// Connects to the server and learns what it has. `None` where no library or server of
    /// PipeWire has an audio device, as one that serves video alone has not. `streams` says whether
    /// the connection is for streams, whose thread then gets realtime scheduling.
    pub(super) fn new(streams: bool) -> Result<Option<Connection>, AudioError> {
        let Some(library) = library::library() else {
            return Ok(None);
        };
        let functions = &library.functions;
        // SAFETY: the name is a string.
        let thread = unsafe { (functions.pw_thread_loop_new)(c"plughost".as_ptr(), NO_DICT) };
        if thread.is_null() {
            return Err(last_error());
        }
        let mut connection = Connection {
            library,
            thread,
            context: null_mut(),
            core: Cell::new(null_mut()),
            listener: Arc::new(Listener {
                library,
                streams,
                registry: Cell::new(null_mut()),
                core_hook: UnsafeCell::new(Hook::new()),
                registry_hook: UnsafeCell::new(Hook::new()),
                bound: RefCell::default(),
                told: Mutex::default(),
                changed: Condvar::new(),
            }),
        };
        let config = library.realtime_config();
        let properties = match config.filter(|_| streams) {
            Some(config) => library.properties(&[(c"config.name", config)]),
            None if streams => NO_PROPERTIES,
            // Realtime scheduling may take a question to rtkit, which a list has no use for.
            None => library.properties(&[(c"module.rt", c"false")]),
        };
        // SAFETY: the loop is valid and does not run yet; the call takes the properties.
        connection.context = unsafe {
            let main = (functions.pw_thread_loop_get_loop)(thread);
            (functions.pw_context_new)(main, properties, 0)
        };
        // A library without its configuration or its modules serves no more than one without a
        // server.
        if connection.context.is_null() {
            return Ok(None);
        }
        // SAFETY: the loop is valid.
        let started = unsafe { (functions.pw_thread_loop_start)(thread) };
        if started < 0 {
            return Err(AudioError::System(started.saturating_neg()));
        }
        if !connection.connect() {
            return Ok(None);
        }
        let limit = Instant::now() + ANSWERS;
        // The first answer comes after the globals, whose metadata is then listened to, and the
        // second after what that holds.
        for _ in 0..2 {
            connection.ask(limit)?;
        }
        let serves = {
            let told = connection.listener.told();
            told.graph.supported && !told.graph.nodes.is_empty()
        };
        Ok(serves.then_some(connection))
    }

    /// Connects the core and listens to it and to its registry; `false` where there is no server.
    fn connect(&self) -> bool {
        // Held until the listeners are there: the loop's thread takes the answers as they come.
        let _locked = self.lock();
        let connect = self.library.functions.pw_context_connect;
        // SAFETY: the context is valid and its loop locked.
        let core = unsafe { connect(self.context, NO_PROPERTIES, 0) };
        if core.is_null() {
            return false;
        }
        self.core.set(core);
        let listener = &*self.listener;
        let data = listener.data();
        // SAFETY: the core is connected and the loop locked. The listener has the hooks, and stays
        // until the core is gone, which takes the registry with it.
        unsafe {
            library::listen(core, listener.core_hook.get(), &CORE_EVENTS, data);
            let registry = library::registry(core);
            if registry.is_null() {
                return false;
            }
            listener.registry.set(registry);
            library::listen(
                registry,
                listener.registry_hook.get(),
                &REGISTRY_EVENTS,
                data,
            );
        }
        true
    }

    /// Waits until the server has answered all that was asked of it so far.
    fn ask(&self, limit: Instant) -> Result<(), AudioError> {
        let question = {
            let _locked = self.lock();
            // SAFETY: the core is connected and its loop locked.
            unsafe { library::sync(self.core.get()) }
        };
        let left = limit.saturating_duration_since(Instant::now());
        let waits = |told: &mut Told| told.graph.answered != Some(question) && !told.graph.lost;
        let (told, waited) = (self.listener.changed)
            .wait_timeout_while(self.listener.told(), left, waits)
            .unwrap_or_else(PoisonError::into_inner);
        if told.graph.lost {
            return Err(AudioError::System(told.graph.error.unwrap_or(EPIPE)));
        }
        if waited.timed_out() {
            return Err(AudioError::System(Errno::TIMEDOUT.raw_os_error()));
        }
        Ok(())
    }

    /// Locks the loop. The caller holds no lock that a callback of the loop takes.
    pub(super) fn lock(&self) -> Locked<'_> {
        // SAFETY: the loop is there as long as the connection.
        unsafe { (self.library.functions.pw_thread_loop_lock)(self.thread) };
        Locked(self)
    }

    /// Reads the graph, without a call into the library meanwhile.
    pub(super) fn read<T>(&self, read: impl FnOnce(&Graph) -> T) -> T {
        read(&self.listener.told().graph)
    }

    /// Has `watch` look at the graph now and after each change of it.
    pub(super) fn watch(&self, watch: Watch) {
        self.listener.told().watch = Some(watch);
        self.listener.update(|_| ());
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let functions = &self.library.functions;
        let locked = self.lock();
        let bound = self.listener.bound.take();
        let registry = self.listener.registry.replace(null_mut());
        let core = self.core.get();
        // SAFETY: each object is valid if it was made, and is ended once, the ones made last first,
        // under the loop's lock; the streams of the core are gone before it.
        unsafe {
            // The core does not free the proxies that were asked for here.
            for bound in bound.values() {
                (functions.pw_proxy_destroy)(bound.proxy);
            }
            if !registry.is_null() {
                (functions.pw_proxy_destroy)(registry.cast());
            }
            if !core.is_null() {
                (functions.pw_core_disconnect)(core);
            }
            if !self.context.is_null() {
                (functions.pw_context_destroy)(self.context);
            }
        }
        drop(locked);
        // SAFETY: the loop is valid, and stopping it waits for its thread, so nothing has it locked.
        unsafe {
            (functions.pw_thread_loop_stop)(self.thread);
            (functions.pw_thread_loop_destroy)(self.thread);
        }
    }
}

static CORE_EVENTS: CoreEvents = CoreEvents {
    version: 0,
    info: Some(core_info),
    done: Some(core_done),
    ping: None,
    error: Some(core_error),
    others: [None; 4],
};

static REGISTRY_EVENTS: RegistryEvents = RegistryEvents {
    version: 0,
    global: Some(global),
    global_remove: Some(global_remove),
};

static NODE_EVENTS: NodeEvents = NodeEvents {
    version: 0,
    info: Some(node_info),
    param: None,
};

static DEFAULT_EVENTS: MetadataEvents = MetadataEvents {
    version: 0,
    property: Some(default_property),
};

static SETTINGS_EVENTS: MetadataEvents = MetadataEvents {
    version: 0,
    property: Some(settings_property),
};

/// The listener that `data` is.
///
/// # Safety
///
/// `data` is the [`Listener`] that a connection gave its core, during a callback.
unsafe fn listener<'a>(data: *mut c_void) -> &'a Listener {
    // SAFETY: by this function's contract; the listener outlives the core.
    unsafe { &*data.cast::<Listener>() }
}

unsafe extern "C" fn core_info(data: *mut c_void, info: *const CoreInfo) {
    // SAFETY: the library gives the data it was given, and an info that is valid during the call.
    let (listener, version) = unsafe { (listener(data), library::text((*info).version)) };
    let version = version.and_then(library::version_of);
    listener.update(|graph| graph.supported = version.is_some_and(|version| version >= OLDEST));
}

unsafe extern "C" fn core_done(data: *mut c_void, _id: u32, question: c_int) {
    // SAFETY: the library gives the data it was given.
    let listener = unsafe { listener(data) };
    listener.update(|graph| graph.answered = Some(question));
}

unsafe extern "C" fn core_error(
    data: *mut c_void,
    id: u32,
    _question: c_int,
    result: c_int,
    _message: *const c_char,
) {
    // SAFETY: the library gives the data it was given.
    let listener = unsafe { listener(data) };
    let code = result.saturating_neg();
    listener.update(|graph| {
        graph.error = Some(code);
        graph.lost |= id == CORE && code == EPIPE;
    });
}

unsafe extern "C" fn global(
    data: *mut c_void,
    id: u32,
    _permissions: u32,
    kind: *const c_char,
    _version: u32,
    properties: *const Dict,
) {
    // SAFETY: the library gives the data it was given, a string and a dictionary or null, which are
    // valid during the call.
    let (listener, is) = unsafe { (listener(data), |of: &CStr| library::is(kind, of)) };
    // SAFETY: as above.
    let get = |key: &CStr| unsafe { Dict::get(properties, key) }.map(str::to_owned);
    if is(library::NODE) {
        listener.update(|graph| graph.add_node(id, get));
        if listener.streams {
            // SAFETY: the global is a node of the registry that this event is of, whose loop is
            // locked during it.
            unsafe { listener.bind(id, library::NODE, None, &NODE_EVENTS) };
        }
    } else if is(library::LINK) {
        listener.update(|graph| graph.add_link(id, get));
    } else if is(library::PORT) {
        listener.update(|graph| graph.add_port(id, get));
    } else if is(library::METADATA)
        && let Some(name) = get(c"metadata.name")
    {
        let events = match name.as_str() {
            "default" => &DEFAULT_EVENTS,
            "settings" => &SETTINGS_EVENTS,
            _ => return,
        };
        let is_bound = (listener.bound.borrow().values())
            .any(|bound| bound.metadata.as_deref() == Some(name.as_str()));
        if !is_bound {
            // SAFETY: as for a node.
            unsafe { listener.bind(id, library::METADATA, Some(name), events) };
        }
    }
}

/// What a node tells of itself, as the properties that its global has not.
unsafe extern "C" fn node_info(data: *mut c_void, info: *const NodeInfo) {
    // SAFETY: the library gives the data it was given, and an info that is valid during the call.
    let (listener, info) = unsafe { (listener(data), &*info) };
    if info.changes & CHANGED_PROPERTIES == 0 {
        return;
    }
    // SAFETY: the dictionary is null or valid during the call.
    let group = unsafe { Dict::get(info.properties, c"node.link-group") }.map(str::to_owned);
    listener.update(|graph| match group {
        Some(group) => graph.link_groups.insert(info.id, group),
        None => graph.link_groups.remove(&info.id),
    });
}

unsafe extern "C" fn global_remove(data: *mut c_void, id: u32) {
    // SAFETY: the library gives the data it was given.
    let listener = unsafe { listener(data) };
    let bound = listener.bound.borrow_mut().remove(&id);
    if let Some(bound) = bound {
        // SAFETY: the proxy was not destroyed yet, and the loop is locked during its callbacks.
        // Nothing is told to the hook any more, which is dropped after this.
        unsafe { (listener.library.functions.pw_proxy_destroy)(bound.proxy) };
    }
    listener.update(|graph| {
        graph.nodes.remove(&id);
        graph.ports.remove(&id);
        graph.links.remove(&id);
        graph.link_groups.remove(&id);
    });
}

unsafe extern "C" fn default_property(
    data: *mut c_void,
    _subject: u32,
    key: *const c_char,
    _kind: *const c_char,
    value: *const c_char,
) -> c_int {
    // SAFETY: the library gives the data it was given and strings or null, valid during the call.
    let (listener, key) = unsafe { (listener(data), library::text(key)) };
    let direction = match key {
        Some("default.audio.sink") => Direction::Output,
        Some("default.audio.source") => Direction::Input,
        // Without a key, all are cleared: the session manager ends, and one that takes its place
        // tells them anew.
        _ => return 0,
    };
    // SAFETY: as above.
    let value = (!value.is_null()).then(|| unsafe { CStr::from_ptr(value) });
    let name = value.and_then(|value| library::json_value(listener.library, value, c"name"));
    listener.update(|graph| match direction {
        Direction::Input => graph.default_input = name,
        Direction::Output => graph.default_output = name,
    });
    0
}

unsafe extern "C" fn settings_property(
    data: *mut c_void,
    _subject: u32,
    key: *const c_char,
    _kind: *const c_char,
    value: *const c_char,
) -> c_int {
    // SAFETY: the library gives the data it was given and strings or null, valid during the call.
    let (listener, key, value) =
        unsafe { (listener(data), library::text(key), library::text(value)) };
    if let Some(key) = key {
        listener.update(|graph| graph.settings.set(key, value));
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_feeds_what_its_links_and_link_groups_lead_to() {
        const OUTPUT: u32 = 1;
        const INPUT: u32 = 2;
        for (what, links, groups, feeds) in [
            ("two devices apart", &[][..], &[][..], false),
            (
                "the ends of a cable",
                &[],
                &[(OUTPUT, "cable"), (INPUT, "cable")],
                true,
            ),
            (
                "two cables that nothing links",
                &[],
                &[(OUTPUT, "a"), (3, "a"), (4, "b"), (INPUT, "b")],
                false,
            ),
            (
                "a chain of two cables",
                &[(3, 4)],
                &[(OUTPUT, "a"), (3, "a"), (4, "b"), (INPUT, "b")],
                true,
            ),
            (
                "a loopback on the output's monitor",
                &[(OUTPUT, 3)],
                &[(3, "loopback"), (INPUT, "loopback")],
                true,
            ),
            (
                "a loopback from the input to the output",
                &[(INPUT, 3), (4, OUTPUT)],
                &[(3, "loopback"), (4, "loopback")],
                false,
            ),
            ("links in a circle", &[(OUTPUT, 3), (3, OUTPUT)], &[], false),
        ] {
            let graph = Graph {
                links: (10..).zip(links.iter().copied()).collect(),
                link_groups: (groups.iter())
                    .map(|(node, group)| (*node, (*group).to_owned()))
                    .collect(),
                ..Default::default()
            };
            assert_eq!(graph.feeds(OUTPUT, INPUT), feeds, "{what}");
            assert!(graph.feeds(OUTPUT, OUTPUT), "one node for both");
        }
    }

    #[test]
    fn a_monitor_is_an_input_of_a_virtual_source_alone() {
        for (class, ports, channels) in [
            ("Audio/Sink", &[("0", "true"), ("1", "true")][..], None),
            (
                "Audio/Source/Virtual",
                &[("0", "true"), ("1", "true")],
                Some(2),
            ),
            ("Audio/Duplex", &[("0", "false"), ("1", "true")], Some(1)),
        ] {
            let mut graph: Graph = Default::default();
            graph.add_node(1, |key| {
                let value = match key.to_str().ok()? {
                    "media.class" => class,
                    "object.serial" => "1",
                    "node.name" => "device",
                    _ => return None,
                };
                Some(value.to_owned())
            });
            for (id, (index, monitor)) in (2..).zip(ports) {
                graph.add_port(id, |key| {
                    let value = match key.to_str().ok()? {
                        "node.id" => "1",
                        "port.id" => index,
                        "port.direction" => "out",
                        "port.monitor" => monitor,
                        _ => return None,
                    };
                    Some(value.to_owned())
                });
            }
            let device = DeviceChoice::Id(DeviceId::new("device"));
            let found = graph.find(&device, Direction::Input).ok();
            let found = found.map(|(_, positions)| positions.len());
            assert_eq!(found, channels, "{class}");
        }
    }
}

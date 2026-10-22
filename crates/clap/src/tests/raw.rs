use crate::Plugin;
use clack_host::entry::EntryDescriptor;
use clack_host::plugin::PluginDescriptor;
use clack_host::prelude::PluginEntry;
use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, CLAP_PORT_MONO, clap_audio_port_info,
    clap_plugin_audio_ports,
};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::id::CLAP_INVALID_ID;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::{CLAP_PROCESS_ERROR, clap_process, clap_process_status};
use clap_sys::string_sizes::CLAP_NAME_SIZE;
use clap_sys::version::CLAP_VERSION;
use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

const ID: &str = "mixer-clap.test.silent-failure";
const NAME: &str = "Silent Failure";
const PARTIAL_OUTPUT: f32 = 0.75;

thread_local! {
    static NEXT: RefCell<Option<Arc<AtomicUsize>>> = const { RefCell::new(None) };
}

pub(crate) fn open() -> (Plugin, Arc<AtomicUsize>) {
    let process_calls = Arc::new(AtomicUsize::new(0));
    NEXT.set(Some(process_calls.clone()));
    // Claude: ENTRY is a complete static CLAP entry whose factory and plugin callbacks below
    // uphold the CLAP contracts clack relies on.
    let entry =
        unsafe { PluginEntry::load_from_raw(&ENTRY, c"/fixtures/silent-failure.clap") }.unwrap();
    let plugin = Plugin::instantiate(&entry, ID, NAME).unwrap();
    (plugin, process_calls)
}

struct Instance {
    plugin: clap_plugin,
    process_calls: Arc<AtomicUsize>,
}

static ENTRY: EntryDescriptor = EntryDescriptor {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(get_factory),
};

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(plugin_count),
    get_plugin_descriptor: Some(plugin_descriptor),
    create_plugin: Some(create_plugin),
};

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(port_count),
    get: Some(port_info),
};

fn descriptor() -> &'static clap_plugin_descriptor {
    static DESCRIPTOR: OnceLock<PluginDescriptor> = OnceLock::new();
    DESCRIPTOR
        .get_or_init(|| PluginDescriptor::new(ID, NAME))
        .as_raw()
}

extern "C" fn entry_init(_path: *const c_char) -> bool {
    true
}

extern "C" fn entry_deinit() {}

extern "C" fn get_factory(factory_id: *const c_char) -> *const c_void {
    // Claude: the host passes a NUL-terminated factory id.
    let factory_id = unsafe { CStr::from_ptr(factory_id) };
    if factory_id == CLAP_PLUGIN_FACTORY_ID {
        (&raw const FACTORY).cast()
    } else {
        ptr::null()
    }
}

extern "C" fn plugin_count(_factory: *const clap_plugin_factory) -> u32 {
    1
}

extern "C" fn plugin_descriptor(
    _factory: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    if index == 0 {
        descriptor()
    } else {
        ptr::null()
    }
}

extern "C" fn create_plugin(
    _factory: *const clap_plugin_factory,
    _host: *const clap_host,
    plugin_id: *const c_char,
) -> *const clap_plugin {
    // Claude: the host passes a NUL-terminated plugin id.
    let plugin_id = unsafe { CStr::from_ptr(plugin_id) };
    let Some(process_calls) = NEXT.take() else {
        return ptr::null();
    };
    if plugin_id.to_bytes() != ID.as_bytes() {
        return ptr::null();
    }
    let instance = Box::into_raw(Box::new(Instance {
        plugin: clap_plugin {
            desc: descriptor(),
            plugin_data: ptr::null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(plugin_noop),
            start_processing: Some(start_processing),
            stop_processing: Some(plugin_noop),
            reset: Some(plugin_noop),
            process: Some(process),
            get_extension: Some(get_extension),
            on_main_thread: Some(plugin_noop),
        },
        process_calls,
    }));
    // Claude: instance was just allocated above and is only freed by destroy.
    unsafe {
        (*instance).plugin.plugin_data = instance.cast();
        &raw const (*instance).plugin
    }
}

extern "C" fn init(_plugin: *const clap_plugin) -> bool {
    true
}

extern "C" fn destroy(plugin: *const clap_plugin) {
    // Claude: plugin_data is the Box created in create_plugin, and the host calls destroy once.
    drop(unsafe { Box::from_raw((*plugin).plugin_data.cast::<Instance>()) });
}

extern "C" fn activate(_plugin: *const clap_plugin, _rate: f64, _min: u32, _max: u32) -> bool {
    true
}

extern "C" fn start_processing(_plugin: *const clap_plugin) -> bool {
    true
}

extern "C" fn plugin_noop(_plugin: *const clap_plugin) {}

extern "C" fn process(
    plugin: *const clap_plugin,
    process: *const clap_process,
) -> clap_process_status {
    // Claude: plugin_data points at the live Instance, and the host passes a valid process
    // struct whose single output port holds frames_count f32 samples per channel.
    unsafe {
        let instance = &*(*plugin).plugin_data.cast::<Instance>();
        instance.process_calls.fetch_add(1, Ordering::SeqCst);
        let process = &*process;
        let output = &*process.audio_outputs;
        let channel = *output.data32;
        for frame in 0..process.frames_count as usize / 2 {
            *channel.add(frame) = PARTIAL_OUTPUT;
        }
    }
    CLAP_PROCESS_ERROR
}

extern "C" fn get_extension(_plugin: *const clap_plugin, id: *const c_char) -> *const c_void {
    // Claude: the host passes a NUL-terminated extension id.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_AUDIO_PORTS {
        (&raw const AUDIO_PORTS).cast()
    } else {
        ptr::null()
    }
}

extern "C" fn port_count(_plugin: *const clap_plugin, _is_input: bool) -> u32 {
    1
}

extern "C" fn port_info(
    _plugin: *const clap_plugin,
    index: u32,
    _is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    if index != 0 {
        return false;
    }
    // Claude: the host passes a writable clap_audio_port_info.
    unsafe {
        info.write(clap_audio_port_info {
            id: 0,
            name: [0; CLAP_NAME_SIZE],
            flags: CLAP_AUDIO_PORT_IS_MAIN,
            channel_count: 1,
            port_type: CLAP_PORT_MONO.as_ptr(),
            in_place_pair: CLAP_INVALID_ID,
        });
    }
    true
}

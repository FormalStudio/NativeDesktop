//! The parts of GStreamer this crate calls, loaded when they are first needed.

use std::ffi::{CStr, c_char, c_int, c_uint, c_ulong, c_void};
use std::sync::{Arc, OnceLock};

use libloading::Library;

pub type Object = *mut c_void;
pub type Handler = unsafe extern "C" fn();
pub type Notify = unsafe extern "C" fn(*mut c_void, *mut c_void);
pub type LetGo = unsafe extern "C" fn(*mut c_void);
pub type Probe = unsafe extern "C" fn(Object, *mut c_void, *mut c_void) -> c_int;

pub type Listener = unsafe extern "C" fn(Object, Object, *mut c_void) -> c_int;

/// A `GError`.
#[repr(C)]
pub struct Fault {
    pub domain: u32,
    pub code: c_int,
    pub message: *const c_char,
}

pub struct Api {
    _libs: [Library; 4],
    pub lookup: unsafe extern "C" fn(*const c_char, usize) -> c_uint,
    pub connect: unsafe extern "C" fn(Object, *const c_char, Handler, *mut c_void, Option<Notify>, c_uint) -> c_ulong,
    pub factory: unsafe extern "C" fn(Object) -> Object,
    pub metadata: unsafe extern "C" fn(Object, *const c_char) -> *const c_char,
    pub object_name: unsafe extern "C" fn(Object) -> *mut c_char,
    pub plugin: unsafe extern "C" fn(Object) -> *const c_char,
    pub caps: unsafe extern "C" fn(Object) -> Object,
    pub structure: unsafe extern "C" fn(Object, c_uint) -> Object,
    pub name: unsafe extern "C" fn(Object) -> *const c_char,
    pub int: unsafe extern "C" fn(Object, *const c_char, *mut c_int) -> c_int,
    pub boolean: unsafe extern "C" fn(Object, *const c_char, *mut c_int) -> c_int,
    pub string: unsafe extern "C" fn(Object, *const c_char) -> *const c_char,
    pub value: unsafe extern "C" fn(Object, *const c_char) -> Object,
    pub boxed: unsafe extern "C" fn(Object) -> Object,
    pub buffer: unsafe extern "C" fn(*mut c_void) -> Object,
    pub list: unsafe extern "C" fn(*mut c_void) -> Object,
    pub list_length: unsafe extern "C" fn(Object) -> c_uint,
    pub list_get: unsafe extern "C" fn(Object, c_uint) -> Object,
    pub event: unsafe extern "C" fn(*mut c_void) -> Object,
    pub event_caps: unsafe extern "C" fn(Object, *mut Object),
    pub size: unsafe extern "C" fn(Object) -> usize,
    pub allocate: unsafe extern "C" fn(Object, usize, Object) -> Object,
    pub fill: unsafe extern "C" fn(Object, usize, *const u8, usize) -> usize,
    pub writable: unsafe extern "C" fn(Object) -> Object,
    pub append: unsafe extern "C" fn(Object, Object) -> Object,
    pub extract: unsafe extern "C" fn(Object, usize, *mut u8, usize) -> usize,
    pub unref_small: unsafe extern "C" fn(Object),
    pub pad: unsafe extern "C" fn(Object, *const c_char) -> Object,
    pub task: unsafe extern "C" fn(Object) -> c_int,
    pub probe: unsafe extern "C" fn(Object, c_uint, Probe, *mut c_void, Option<LetGo>) -> c_ulong,
    pub lock: unsafe extern "C" fn(Object, c_int) -> c_int,
    pub unref: unsafe extern "C" fn(Object),
    pub get: unsafe extern "C" fn(Object, *const c_char, ...),
    pub set: unsafe extern "C" fn(Object, *const c_char, ...),
    pub make: unsafe extern "C" fn(*const c_char, *const c_char) -> Object,
    pub bin: unsafe extern "C" fn(*const c_char, c_int, *mut *mut Fault) -> Object,
    pub within: unsafe extern "C" fn(Object, *const c_char) -> Object,
    pub sink: unsafe extern "C" fn(Object) -> Object,
    pub state: unsafe extern "C" fn(Object, c_int) -> c_int,
    pub duration: unsafe extern "C" fn(Object, c_int, *mut i64) -> c_int,
    pub seek: unsafe extern "C" fn(Object, c_int, c_int, i64) -> c_int,
    pub bus: unsafe extern "C" fn(Object) -> Object,
    pub listen: unsafe extern "C" fn(Object, Option<Listener>, *mut c_void, Option<LetGo>),
    pub fault: unsafe extern "C" fn(Object, *mut *mut Fault, *mut *mut c_char),
    pub init: unsafe extern "C" fn(*mut c_int, *mut c_void, *mut *mut Fault) -> c_int,
    pub load_plugin: unsafe extern "C" fn(*const c_char) -> Object,
    pub fraction: unsafe extern "C" fn(Object, *const c_char, *mut c_int, *mut c_int) -> c_int,
    pub sample_buffer: unsafe extern "C" fn(Object) -> Object,
    pub sample_caps: unsafe extern "C" fn(Object) -> Object,
    pub has_property: unsafe extern "C" fn(*const c_void, *const c_char) -> *const c_void,
    pub uri: unsafe extern "C" fn(*const c_char, *mut *mut Fault) -> *mut c_char,
    pub free: unsafe extern "C" fn(*mut c_void),
    pub free_fault: unsafe extern "C" fn(*mut Fault),
    pub stream_fault: unsafe extern "C" fn() -> u32,
    pub core_fault: unsafe extern "C" fn() -> u32,
    pub push: unsafe extern "C" fn(Object, Object) -> c_int,
    pub end: unsafe extern "C" fn(Object) -> c_int,
    pub preroll: unsafe extern "C" fn(Object, u64) -> Object,
}

pub fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn load() -> Result<Api, String> {
    // SAFETY: neither library's initializer has preconditions, and each field has the C type of
    // the symbol it is loaded from.
    let load = || unsafe {
        let gst = Library::new("libgstreamer-1.0.so.0")?;
        let gobject = Library::new("libgobject-2.0.so.0")?;
        let glib = Library::new("libglib-2.0.so.0")?;
        let app = Library::new("libgstapp-1.0.so.0")?;
        Ok(Api {
            lookup: *gobject.get(b"g_signal_lookup")?,
            connect: *gobject.get(b"g_signal_connect_data")?,
            factory: *gst.get(b"gst_element_get_factory")?,
            metadata: *gst.get(b"gst_element_factory_get_metadata")?,
            object_name: *gst.get(b"gst_object_get_name")?,
            plugin: *gst.get(b"gst_plugin_feature_get_plugin_name")?,
            caps: *gst.get(b"gst_pad_get_current_caps")?,
            structure: *gst.get(b"gst_caps_get_structure")?,
            name: *gst.get(b"gst_structure_get_name")?,
            int: *gst.get(b"gst_structure_get_int")?,
            boolean: *gst.get(b"gst_structure_get_boolean")?,
            string: *gst.get(b"gst_structure_get_string")?,
            value: *gst.get(b"gst_structure_get_value")?,
            boxed: *gobject.get(b"g_value_get_boxed")?,
            buffer: *gst.get(b"gst_pad_probe_info_get_buffer")?,
            list: *gst.get(b"gst_pad_probe_info_get_buffer_list")?,
            list_length: *gst.get(b"gst_buffer_list_length")?,
            list_get: *gst.get(b"gst_buffer_list_get")?,
            event: *gst.get(b"gst_pad_probe_info_get_event")?,
            event_caps: *gst.get(b"gst_event_parse_caps")?,
            size: *gst.get(b"gst_buffer_get_size")?,
            allocate: *gst.get(b"gst_buffer_new_allocate")?,
            fill: *gst.get(b"gst_buffer_fill")?,
            writable: *gst.get(b"gst_mini_object_make_writable")?,
            append: *gst.get(b"gst_buffer_append")?,
            extract: *gst.get(b"gst_buffer_extract")?,
            unref_small: *gst.get(b"gst_mini_object_unref")?,
            pad: *gst.get(b"gst_element_get_static_pad")?,
            task: *gst.get(b"gst_pad_get_task_state")?,
            probe: *gst.get(b"gst_pad_add_probe")?,
            lock: *gst.get(b"gst_element_set_locked_state")?,
            unref: *gst.get(b"gst_object_unref")?,
            get: *gobject.get(b"g_object_get")?,
            set: *gobject.get(b"g_object_set")?,
            make: *gst.get(b"gst_element_factory_make")?,
            bin: *gst.get(b"gst_parse_bin_from_description")?,
            within: *gst.get(b"gst_bin_get_by_name")?,
            sink: *gst.get(b"gst_object_ref_sink")?,
            state: *gst.get(b"gst_element_set_state")?,
            duration: *gst.get(b"gst_element_query_duration")?,
            seek: *gst.get(b"gst_element_seek_simple")?,
            bus: *gst.get(b"gst_element_get_bus")?,
            listen: *gst.get(b"gst_bus_set_sync_handler")?,
            fault: *gst.get(b"gst_message_parse_error")?,
            init: *gst.get(b"gst_init_check")?,
            load_plugin: *gst.get(b"gst_plugin_load_by_name")?,
            fraction: *gst.get(b"gst_structure_get_fraction")?,
            sample_buffer: *gst.get(b"gst_sample_get_buffer")?,
            sample_caps: *gst.get(b"gst_sample_get_caps")?,
            has_property: *gobject.get(b"g_object_class_find_property")?,
            uri: *gst.get(b"gst_filename_to_uri")?,
            free: *glib.get(b"g_free")?,
            free_fault: *glib.get(b"g_error_free")?,
            stream_fault: *gst.get(b"gst_stream_error_quark")?,
            core_fault: *gst.get(b"gst_core_error_quark")?,
            push: *app.get(b"gst_app_src_push_buffer")?,
            end: *app.get(b"gst_app_src_end_of_stream")?,
            preroll: *app.get(b"gst_app_sink_try_pull_preroll")?,
            _libs: [gst, gobject, glib, app],
        })
    };
    load().map_err(|e: libloading::Error| format!("gstreamer: {e}"))
}

/// # Safety
/// `text` is a string that outlives the call, or null.
pub unsafe fn read<'a>(text: *const c_char) -> &'a str {
    if text.is_null() { "" } else { unsafe { CStr::from_ptr(text) }.to_str().unwrap_or_default() }
}

impl Api {
    /// The name of an element or a factory.
    ///
    /// # Safety
    /// `object` is live.
    pub unsafe fn name_of(&self, object: Object) -> String {
        // SAFETY: the name is a copy, ours to free.
        unsafe {
            let name = (self.object_name)(object);
            let text = read(name).to_owned();
            (self.free)(name.cast());
            text
        }
    }

    /// Connects `handler` with a reference to `data`, which goes with it.
    ///
    /// # Safety
    /// `object` is live and `handler` has the signature of its `signal`, with the reference last.
    pub unsafe fn connect_with<T>(&self, object: Object, signal: &CStr, handler: Handler, data: &Arc<T>) -> bool {
        let data = Arc::into_raw(data.clone()).cast_mut().cast();
        // SAFETY: as above; `release` gives the reference back with the handler.
        unsafe { (self.connect)(object, signal.as_ptr(), handler, data, Some(release::<T>), 0) != 0 }
    }
}

unsafe extern "C" fn release<T>(data: *mut c_void, _: *mut c_void) {
    // SAFETY: the reference `connect_with` let go of, given back once.
    drop(unsafe { Arc::from_raw(data.cast_const().cast::<T>()) });
}

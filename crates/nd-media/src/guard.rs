use std::ffi::{CStr, c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use libloading::Library;

type Object = *mut c_void;
type Setup = unsafe extern "C" fn(Object, Object, *mut c_void);
type Notify = unsafe extern "C" fn(*mut c_void, *mut c_void);
type Probe = unsafe extern "C" fn(Object, *mut c_void, *mut c_void) -> c_int;

struct Api {
    _libs: [Library; 2],
    connect: unsafe extern "C" fn(Object, *const c_char, Setup, *mut c_void, Option<Notify>, c_uint) -> c_ulong,
    factory: unsafe extern "C" fn(Object) -> Object,
    metadata: unsafe extern "C" fn(Object, *const c_char) -> *const c_char,
    pad: unsafe extern "C" fn(Object, *const c_char) -> Object,
    probe: unsafe extern "C" fn(Object, c_uint, Probe, *mut c_void, *mut c_void) -> c_ulong,
    lock: unsafe extern "C" fn(Object, c_int) -> c_int,
    unref: unsafe extern "C" fn(Object),
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn load() -> Result<Api, String> {
    // SAFETY: neither library's initializer has preconditions, and each field has the C type of
    // the symbol it is loaded from.
    let load = || unsafe {
        let gst = Library::new("libgstreamer-1.0.so.0")?;
        let gobject = Library::new("libgobject-2.0.so.0")?;
        Ok(Api {
            connect: *gobject.get(b"g_signal_connect_data")?,
            factory: *gst.get(b"gst_element_get_factory")?,
            metadata: *gst.get(b"gst_element_factory_get_metadata")?,
            pad: *gst.get(b"gst_element_get_static_pad")?,
            probe: *gst.get(b"gst_pad_add_probe")?,
            lock: *gst.get(b"gst_element_set_locked_state")?,
            unref: *gst.get(b"gst_object_unref")?,
            _libs: [gst, gobject],
        })
    };
    load().map_err(|e: libloading::Error| format!("gstreamer: {e}"))
}

/// Keeps one `playbin` with a local file off the network.
pub struct Guard(Arc<AtomicBool>);

impl Guard {
    /// Watches every element `playbin` takes in: a demuxer of HLS, DASH, Smooth Streaming or SDP
    /// gets no data and so asks for nothing. Other pipelines keep theirs.
    ///
    /// # Safety
    /// `playbin` is a live `playbin` element that has not left its first state.
    pub unsafe fn new(playbin: *mut c_void) -> Result<Self, String> {
        let api = api()?;
        let refused = Arc::new(AtomicBool::new(false));
        let data = Arc::into_raw(refused.clone()).cast_mut().cast();
        // SAFETY: the signal's own signature; `release` gives the reference back with the handler.
        let connected = unsafe { (api.connect)(playbin, c"element-setup".as_ptr(), setup, data, Some(release), 0) };
        if connected == 0 { Err("this gstreamer cannot be kept off the network".into()) } else { Ok(Self(refused)) }
    }

    /// Whether the file wanted something of the network. Nothing plays then.
    pub fn is_refused(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

unsafe extern "C" fn release(data: *mut c_void, _: *mut c_void) {
    // SAFETY: the reference `Guard::new` let go of, given back once.
    drop(unsafe { Arc::from_raw(data.cast_const().cast::<AtomicBool>()) });
}

/// `Editing` is a timeline that names its clips.
const REACHES: [&str; 3] = ["Adaptive", "Network", "Editing"];
/// Buffers, buffer lists and events on their way down.
const DOWNSTREAM: c_uint = 0x70;
const DROP: c_int = 0;

unsafe extern "C" fn setup(_: Object, element: Object, refused: *mut c_void) {
    let Ok(api) = api() else { return };
    // SAFETY: a live element, on the thread that adds it, before it has run; its class is a
    // string of its factory.
    unsafe {
        let factory = (api.factory)(element);
        if factory.is_null() {
            return;
        }
        let class = (api.metadata)(factory, c"klass".as_ptr());
        if class.is_null() || !REACHES.iter().any(|r| CStr::from_ptr(class).to_string_lossy().contains(r)) {
            return;
        }
        (*refused.cast_const().cast::<AtomicBool>()).store(true, Ordering::SeqCst);
        let pad = (api.pad)(element, c"sink".as_ptr());
        if pad.is_null() {
            (api.lock)(element, 1);
        } else {
            (api.probe)(pad, DOWNSTREAM, dropped, null_mut(), null_mut());
            (api.unref)(pad);
        }
    }
}

unsafe extern "C" fn dropped(_: Object, _: *mut c_void, _: *mut c_void) -> c_int {
    DROP
}

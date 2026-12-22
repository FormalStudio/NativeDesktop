use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::LazyLock;

use libloading::Library;

#[derive(Default)]
pub(super) struct Info {
    pub custom_file: Option<PathBuf>,
    pub custom_name: Option<String>,
    pub names: Vec<String>,
    pub emblems: Vec<String>,
}

type Object = *mut c_void;
type Text = *const c_char;

struct Gio {
    _lib: Library,
    file: unsafe extern "C" fn(Text) -> Object,
    query: unsafe extern "C" fn(Object, Text, c_int, Object, *mut Object) -> Object,
    string: unsafe extern "C" fn(Object, Text) -> Text,
    strings: unsafe extern "C" fn(Object, Text) -> *const Text,
    symlink: unsafe extern "C" fn(Object) -> c_int,
    icon: unsafe extern "C" fn(Object) -> Object,
    themed_type: unsafe extern "C" fn() -> usize,
    is_a: unsafe extern "C" fn(Object, usize) -> c_int,
    names: unsafe extern "C" fn(Object) -> *const Text,
    filename: unsafe extern "C" fn(Text, *mut Text, *mut Object) -> *mut c_char,
    free: unsafe extern "C" fn(Object),
    unref: unsafe extern "C" fn(Object),
}

// GIO is optional on Linux. Keep its GTypes and module registrations alive for the process.
static GIO: LazyLock<Option<Gio>> = LazyLock::new(|| unsafe {
    let lib = Library::new("libgio-2.0.so.0").ok()?;
    Some(Gio {
        file: *lib.get(b"g_file_new_for_path").ok()?,
        query: *lib.get(b"g_file_query_info").ok()?,
        string: *lib.get(b"g_file_info_get_attribute_string").ok()?,
        strings: *lib.get(b"g_file_info_get_attribute_stringv").ok()?,
        symlink: *lib.get(b"g_file_info_get_is_symlink").ok()?,
        icon: *lib.get(b"g_file_info_get_icon").ok()?,
        themed_type: *lib.get(b"g_themed_icon_get_type").ok()?,
        is_a: *lib.get(b"g_type_check_instance_is_a").ok()?,
        names: *lib.get(b"g_themed_icon_get_names").ok()?,
        filename: *lib.get(b"g_filename_from_uri").ok()?,
        free: *lib.get(b"g_free").ok()?,
        unref: *lib.get(b"g_object_unref").ok()?,
        _lib: lib,
    })
});

unsafe fn strings(mut values: *const Text) -> Vec<String> {
    let mut result = Vec::new();
    unsafe {
        while !values.is_null() && !(*values).is_null() {
            result.push(CStr::from_ptr(*values).to_string_lossy().into_owned());
            values = values.add(1);
        }
    }
    result
}

fn local_file(gio: &Gio, uri: &CStr) -> Option<PathBuf> {
    if !uri.to_bytes().starts_with(b"file:///") && !uri.to_bytes().starts_with(b"file://localhost/") {
        return None;
    }
    unsafe {
        let path = (gio.filename)(uri.as_ptr(), null_mut(), null_mut());
        if path.is_null() {
            return None;
        }
        let result = PathBuf::from(OsStr::from_bytes(CStr::from_ptr(path).to_bytes()));
        (gio.free)(path.cast());
        Some(result)
    }
}

pub(super) fn query(path: &Path) -> Option<Info> {
    let gio = GIO.as_ref()?;
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let attrs =
        c"standard::icon,standard::is-symlink,metadata::custom-icon,metadata::custom-icon-name,metadata::emblems";
    // The info owns the GIcon, strings and both null-terminated string vectors.
    unsafe {
        let file = (gio.file)(path.as_ptr());
        if file.is_null() {
            return None;
        }
        let info = (gio.query)(file, attrs.as_ptr(), 0, null_mut(), null_mut());
        (gio.unref)(file);
        if info.is_null() {
            return None;
        }
        let attribute = |key: &CStr| {
            let value = (gio.string)(info, key.as_ptr());
            (!value.is_null()).then(|| CStr::from_ptr(value))
        };
        let mut result = Info {
            custom_file: attribute(c"metadata::custom-icon").and_then(|uri| local_file(gio, uri)),
            custom_name: attribute(c"metadata::custom-icon-name").map(|s| s.to_string_lossy().into_owned()),
            emblems: strings((gio.strings)(info, c"metadata::emblems".as_ptr())),
            names: Vec::new(),
        };
        let icon = (gio.icon)(info);
        if !icon.is_null() && (gio.is_a)(icon, (gio.themed_type)()) != 0 {
            result.names = strings((gio.names)(icon));
        }
        if (gio.symlink)(info) != 0 {
            result.emblems.push("emblem-symbolic-link".into());
        }
        (gio.unref)(info);
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_override_decodes_escaped_paths_only() {
        let Some(gio) = GIO.as_ref() else { return };
        assert_eq!(local_file(gio, c"file:///tmp/My%20Icon.png"), Some("/tmp/My Icon.png".into()));
        assert!(local_file(gio, c"file://remote/tmp/icon.png").is_none());
        assert!(local_file(gio, c"https://example.org/icon.png").is_none());
    }
}

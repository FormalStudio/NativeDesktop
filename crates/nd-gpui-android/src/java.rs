//! Calls into the Java side: `NdActivity` (the `nd run --android` template) owns the IME's
//! `InputConnection`, the window insets listener, the clipboard and URL intents, and reports
//! back through the two natives at the bottom of this file.

use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

use jni::{
    JavaVM,
    objects::{JObject, JString, JValue},
};

use crate::text_input;

static VM: OnceLock<JavaVM> = OnceLock::new();
static INSETS_CHANGED: AtomicBool = AtomicBool::new(false);

fn with_env<T>(f: impl FnOnce(&mut jni::Env) -> Result<T, String>) -> Result<T, String> {
    let vm = match VM.get() {
        Some(vm) => vm,
        None => {
            let ptr = crate::app().vm_as_ptr();
            if ptr.is_null() {
                return Err("no JavaVM".into());
            }
            // SAFETY: android-activity's pointer is the process's VM, valid for its lifetime.
            VM.get_or_init(|| unsafe { JavaVM::from_raw(ptr.cast()) })
        }
    };
    let mut result = None;
    vm.attach_current_thread(|env: &mut jni::Env| -> Result<(), jni::errors::Error> {
        result = Some(f(env));
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    result.unwrap_or_else(|| Err("attach_current_thread did not run".into()))
}

fn activity<'local>(env: &jni::Env<'local>) -> JObject<'local> {
    // SAFETY: a global reference android-activity holds for the activity's lifetime.
    unsafe { JObject::from_raw(env, crate::app().activity_as_ptr().cast()) }
}

/// Calls `NdActivity.<name>`, clearing (and logging) a Java exception instead of leaving it
/// pending on the native thread.
fn call<'local>(
    env: &mut jni::Env<'local>,
    name: &'static jni::strings::JNIStr,
    sig: jni::signature::MethodSignature<'_, '_>,
    args: &[JValue],
) -> Result<jni::objects::JValueOwned<'local>, String> {
    let activity = activity(env);
    env.call_method(&activity, name, sig, args).map_err(|e| {
        env.exception_describe();
        env.exception_clear();
        format!("NdActivity.{name}: {e}")
    })
}

fn string(env: &mut jni::Env<'_>, value: JObject<'_>) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // SAFETY: every method this module reads a string from returns `java.lang.String`.
    let value = unsafe { JString::from_raw(env, value.into_raw()) };
    Some(value.to_string())
}

fn log_failure(what: &str, result: Result<(), String>) {
    if let Err(err) = result {
        log::warn!("{what}: {err}");
    }
}

/// Shows the keyboard for a new IME session, configured by `EditorInfo` flags.
pub(crate) fn show_keyboard(input_type: i32, ime_options: i32) {
    let session = text_input::new_session();
    log_failure(
        "showing the keyboard",
        with_env(|env| {
            call(
                env,
                jni::jni_str!("ndShowKeyboard"),
                jni::jni_sig!("(IIJ)V"),
                &[JValue::Int(input_type), JValue::Int(ime_options), JValue::Long(session as i64)],
            )
            .map(drop)
        }),
    );
}

pub(crate) fn hide_keyboard() {
    let session = text_input::new_session();
    log_failure(
        "hiding the keyboard",
        with_env(|env| {
            call(env, jni::jni_str!("ndHideKeyboard"), jni::jni_sig!("(J)V"), &[JValue::Long(session as i64)]).map(drop)
        }),
    );
}

pub(crate) fn reset_composition() {
    let session = text_input::new_session();
    log_failure(
        "resetting the IME",
        with_env(|env| {
            call(env, jni::jni_str!("ndResetComposition"), jni::jni_sig!("(J)V"), &[JValue::Long(session as i64)])
                .map(drop)
        }),
    );
}

/// Whether the insets listener fired since the last call.
pub(crate) fn take_insets_changed() -> bool {
    INSETS_CHANGED.swap(false, Ordering::AcqRel)
}

/// The window's insets in device pixels, as `NdActivity.ndInsets` packs them: the safe area's
/// left, top, right and bottom, the IME's four edges, then the display's corner radii from top
/// left clockwise. `None` before the decor view has insets.
pub(crate) fn insets() -> Option<[i32; 12]> {
    with_env(|env| {
        let array = call(env, jni::jni_str!("ndInsets"), jni::jni_sig!("()[I"), &[])?.l().map_err(|e| e.to_string())?;
        if array.is_null() {
            return Ok(None);
        }
        // SAFETY: `ndInsets` returns `int[]`.
        let array = unsafe { jni::objects::JIntArray::from_raw(env, array.into_raw()) };
        let mut insets = [0; 12];
        array.get_region(env, 0, &mut insets).map_err(|e| e.to_string())?;
        Ok(Some(insets))
    })
    .unwrap_or_else(|err| {
        log::warn!("reading the window insets: {err}");
        None
    })
}

pub(crate) fn clipboard_text() -> Option<String> {
    with_env(|env| {
        let text = call(env, jni::jni_str!("ndClipboard"), jni::jni_sig!("()Ljava/lang/String;"), &[])?
            .l()
            .map_err(|e| e.to_string())?;
        Ok(string(env, text))
    })
    .unwrap_or_else(|err| {
        log::warn!("reading the clipboard: {err}");
        None
    })
}

pub(crate) fn set_clipboard_text(text: &str) {
    log_failure(
        "writing the clipboard",
        with_env(|env| {
            let text = env.new_string(text).map_err(|e| e.to_string())?;
            call(env, jni::jni_str!("ndSetClipboard"), jni::jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&text)])
                .map(drop)
        }),
    );
}

pub(crate) fn open_url(url: &str) {
    log_failure(
        "opening a URL",
        with_env(|env| {
            let url = env.new_string(url).map_err(|e| e.to_string())?;
            call(env, jni::jni_str!("ndOpenUrl"), jni::jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&url)])
                .map(drop)
        }),
    );
}

/// Dark system bar icons (for a light window) or light ones.
pub(crate) fn set_dark_system_bar_icons(dark: bool) {
    log_failure(
        "setting the system bar icons",
        with_env(|env| {
            call(env, jni::jni_str!("ndSystemBarIcons"), jni::jni_sig!("(Z)V"), &[JValue::Bool(dark)]).map(drop)
        }),
    );
}

/// `Activity.finish`; android-activity's `Destroy` follows.
pub(crate) fn finish() {
    log_failure(
        "finishing the activity",
        with_env(|env| call(env, jni::jni_str!("finish"), jni::jni_sig!("()V"), &[]).map(drop)),
    );
}

/// The current IME subtype's locale as a BCP 47 tag, `None` when the IME names none.
pub(crate) fn keyboard_locale() -> Option<String> {
    with_env(|env| {
        let locale = call(env, jni::jni_str!("ndKeyboardLocale"), jni::jni_sig!("()Ljava/lang/String;"), &[])?
            .l()
            .map_err(|e| e.to_string())?;
        Ok(string(env, locale).filter(|locale| !locale.is_empty()))
    })
    .unwrap_or(None)
}

/// An edit from `NdActivity`'s `InputConnection`, on Android's UI thread.
///
/// # Safety
/// Called by the JVM with a valid environment and a `java.lang.String` or null.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_nd_android_NdActivity_nativeIme(
    mut env: jni::EnvUnowned<'_>,
    _class: jni::objects::JClass<'_>,
    session: jni::sys::jlong,
    kind: jni::sys::jint,
    text: JString<'_>,
    start: jni::sys::jint,
    end: jni::sys::jint,
) {
    let _ = env.with_env(|env| -> Result<(), jni::errors::Error> {
        let text = if text.is_null() { String::new() } else { text.mutf8_chars(env)?.to_string() };
        text_input::enqueue(text_input::ImeEvent {
            session: session as u64,
            kind,
            text,
            start: start.max(0) as usize,
            end: end.max(0) as usize,
        });
        Ok(())
    });
}

/// The decor view's insets changed, on Android's UI thread.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_nd_android_NdActivity_nativeInsetsChanged(
    _env: jni::EnvUnowned<'_>,
    _class: jni::objects::JClass<'_>,
) {
    INSETS_CHANGED.store(true, Ordering::Release);
    crate::frame_source::wake();
}

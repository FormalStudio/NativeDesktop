//! Starting a helper and talking to it on Windows, over two pipes. A file goes along as a handle
//! made in the helper, for reading alone.

use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{
    DUPLICATE_HANDLE_OPTIONS, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
    TRUSTEE_IS_SID, TRUSTEE_W,
};
use windows::Win32::Security::Isolation::DeriveAppContainerSidFromAppContainerName;
use windows::Win32::Security::{
    ACL, CreateRestrictedToken, CreateWellKnownSid, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE,
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, NO_INHERITANCE, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ALL_ACCESS, TOKEN_GROUPS,
    TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel, TokenIsAppContainer,
    TokenLogonSid, WELL_KNOWN_SID_TYPE, WinBuiltinUsersSid, WinLowLabelSid, WinRestrictedCodeSid, WinWorldSid,
};
use windows::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};
use windows::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
use windows::Win32::System::Diagnostics::Debug::{
    GetErrorMode, SEM_FAILCRITICALERRORS, SetErrorMode, THREAD_ERROR_MODE,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOB_OBJECT_UILIMIT, JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, INFINITE,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, PROCESS_MITIGATION_POLICY,
    ProcessDynamicCodePolicy, ProcessExtensionPointDisablePolicy, ProcessImageLoadPolicy, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, SetProcessMitigationPolicy, UpdateProcThreadAttribute,
    WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::{Bounds, Frame, Message};

pub(crate) struct Input {
    line: File,
    helper: Arc<OwnedHandle>,
}

pub(crate) type Output = File;

pub(crate) struct Child {
    id: u32,
    process: Arc<OwnedHandle>,
    /// Its limits, and what ends it: also when the app does, whose last handle this is.
    job: OwnedHandle,
}

type Attempt<T> = windows::core::Result<T>;

/// The container's name, the same for every app: a helper has nothing to keep in it.
const CONTAINER: PCWSTR = w!("nd-helper");
/// `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED`.
const NO_CHILDREN: u32 = 1;
/// Every one of the `JOB_OBJECT_UILIMIT` flags: no clipboard, no windows of others, no desktop.
const NO_UI: JOB_OBJECT_UILIMIT = JOB_OBJECT_UILIMIT(0xff);
/// The last number of the integrity level "low".
const LOW: u32 = 0x1000;

/// What holds a helper, from the strictest on.
#[derive(Clone, Copy)]
enum Cage {
    /// An AppContainer without a capability: no file but the system's, no network.
    Container,
    /// A token that opens what everyone may read and writes nowhere. The network is open to it,
    /// so it runs none of the system's decoders ([`crate::is_weak`]).
    Restricted,
}

/// Whether a container held a helper here once: it is the only cage from then on.
static CONTAINED: AtomicBool = AtomicBool::new(false);
/// Whether the container was let in to the app's files, which is tried once.
static ADMITTED: AtomicBool = AtomicBool::new(false);
/// In a helper, whether it runs outside a container.
static WEAK: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_weak() -> bool {
    WEAK.load(Ordering::Relaxed)
}

fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: called with handles that were just made and belong to nobody else.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

fn raw(handle: &impl AsRawHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

pub(crate) fn spawn(
    program: &Path,
    args: [&str; 3],
    memory: u64,
    is_confined: impl Fn(&Arc<Child>, &mut Output) -> bool,
) -> Result<(Arc<Child>, Input, Output), String> {
    // SAFETY: a flag of this process. One that cannot start would show a message box otherwise.
    unsafe { SetErrorMode(THREAD_ERROR_MODE(GetErrorMode()) | SEM_FAILCRITICALERRORS) };
    let mut why = "the helper could not be confined".to_owned();
    let mut start = |cage: Cage| match launch(program, args, memory, cage) {
        Ok((child, input, mut output)) => {
            let child = Arc::new(child);
            if is_confined(&child, &mut output) {
                return Some((child, input, output));
            }
            child.kill();
            child.wait();
            None
        }
        Err(e) => {
            why = format!("no helper: {}", e.message());
            None
        }
    };
    let contained = CONTAINED.load(Ordering::Relaxed);
    let mut started = start(Cage::Container);
    // The files of an app installed for one user are closed to every container.
    if started.is_none() && !contained && !ADMITTED.swap(true, Ordering::Relaxed) && admit(program).is_ok() {
        started = start(Cage::Container);
    }
    if started.is_some() {
        CONTAINED.store(true, Ordering::Relaxed);
    } else if !contained {
        // For this helper alone: the next one tries the container again.
        started = start(Cage::Restricted);
    }
    started.ok_or(why)
}

/// Lets the container read the executable and the libraries beside it.
fn admit(program: &Path) -> Attempt<()> {
    let beside = program.parent().and_then(|dir| dir.read_dir().ok()).into_iter().flatten().flatten();
    let libraries = beside.map(|entry| entry.path());
    let libraries = libraries.filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")));
    // SAFETY: the name is a constant. The SID is let go of with the process.
    let container = unsafe { DeriveAppContainerSidFromAppContainerName(CONTAINER)? };
    for file in std::iter::once(program.to_owned()).chain(libraries) {
        let name = wide(&file);
        let name = PCWSTR(name.as_ptr());
        // SAFETY: the descriptor holds the old list for as long as it is read, and both it and
        // the new list are freed once.
        unsafe {
            let (mut old, mut new, mut descriptor) =
                (std::ptr::null_mut::<ACL>(), std::ptr::null_mut::<ACL>(), PSECURITY_DESCRIPTOR::default());
            GetNamedSecurityInfoW(
                name,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut old),
                None,
                &mut descriptor,
            )
            .ok()?;
            let entry = EXPLICIT_ACCESS_W {
                grfAccessPermissions: (FILE_GENERIC_READ | FILE_GENERIC_EXECUTE).0,
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: NO_INHERITANCE,
                Trustee: TRUSTEE_W {
                    TrusteeForm: TRUSTEE_IS_SID,
                    ptstrName: PWSTR(container.0.cast()),
                    ..TRUSTEE_W::default()
                },
            };
            let mut done = SetEntriesInAclW(Some(&[entry]), Some(old), &mut new);
            if done.is_ok() {
                done =
                    SetNamedSecurityInfoW(name, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(new), None);
                LocalFree(Some(HLOCAL(new.cast())));
            }
            LocalFree(Some(HLOCAL(descriptor.0)));
            done.ok()?;
        }
    }
    Ok(())
}

/// A pipe's end to read from and its end to write to. Neither goes to another process by itself.
fn pipe() -> Attempt<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: fills the two handles, which are ours alone.
    unsafe { CreatePipe(&mut read, &mut write, None, 0)? };
    Ok((owned(read), owned(write)))
}

/// `handle` once more, for a process that is started with it.
fn to_inherit(handle: &OwnedHandle) -> Attempt<OwnedHandle> {
    let mut copy = HANDLE::default();
    // SAFETY: both processes are this one, and the copy is ours alone.
    unsafe {
        let this = GetCurrentProcess();
        DuplicateHandle(this, raw(handle), this, &mut copy, 0, true, DUPLICATE_SAME_ACCESS)?;
    }
    Ok(owned(copy))
}

/// The settings a process is started with past the plain ones. They point into what is added to
/// them, which has to outlive this.
struct Attributes(Vec<usize>);

impl Attributes {
    fn new(count: u32) -> Attempt<Self> {
        let mut size = 0;
        // SAFETY: without a list it says how long one is, as an error; with one it fills it.
        unsafe {
            let _ = InitializeProcThreadAttributeList(None, count, None, &mut size);
            let mut list = Self(vec![0; size.div_ceil(size_of::<usize>())]);
            InitializeProcThreadAttributeList(Some(list.list()), count, None, &mut size)?;
            Ok(list)
        }
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.0.as_mut_ptr().cast())
    }

    fn add<T>(&mut self, attribute: u32, value: &[T]) -> Attempt<()> {
        let (at, size) = (value.as_ptr().cast(), size_of_val(value));
        // SAFETY: the list was made with room for it.
        unsafe { UpdateProcThreadAttribute(self.list(), 0, attribute as usize, Some(at), size, None, None) }
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: a list that was made, dropped once.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// The variables a helper has: where the system is.
fn environment() -> Vec<u16> {
    let system = system();
    let mut out = Vec::new();
    for (name, value) in [
        ("PATH", system.join("System32")),
        ("SystemDrive", system.ancestors().last().unwrap_or(&system).to_path_buf()),
        ("SystemRoot", system.clone()),
        ("windir", system.clone()),
    ] {
        let value = value.to_string_lossy();
        out.extend(wide(format!("{name}={}", value.trim_end_matches('\\'))));
    }
    out.push(0);
    out
}

fn system() -> PathBuf {
    std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}

fn launch(program: &Path, args: [&str; 3], memory: u64, cage: Cage) -> Attempt<(Child, Input, Output)> {
    let ((from_app, to_helper), (from_helper, to_app)) = (pipe()?, pipe()?);
    let nowhere = OwnedHandle::from(File::options().write(true).open("NUL").map_err(windows::core::Error::from)?);
    let theirs = [to_inherit(&from_app)?, to_inherit(&to_app)?, to_inherit(&nowhere)?];
    let handles = theirs.each_ref().map(raw);
    let mut capabilities = SECURITY_CAPABILITIES::default();
    let mut attributes = Attributes::new(3)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &[NO_CHILDREN])?;
    let token = match cage {
        Cage::Container => {
            // SAFETY: the name is a constant.
            capabilities.AppContainerSid = unsafe { DeriveAppContainerSidFromAppContainerName(CONTAINER)? };
            attributes.add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, std::slice::from_ref(&capabilities))?;
            None
        }
        Cage::Restricted => Some(restricted()?),
    };
    // Before the process, which would be left behind suspended if this failed.
    let job = job(memory)?;
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: handles[0],
            hStdOutput: handles[1],
            hStdError: handles[2],
            ..STARTUPINFOW::default()
        },
        lpAttributeList: attributes.list(),
    };
    // None of the arguments has a space or a quote in it.
    let mut line = wide(format!("nd-helper {}", args.join(" ")));
    let (program, environment, folder) = (wide(program), environment(), wide(system().join("System32")));
    let mut started = PROCESS_INFORMATION::default();
    // SAFETY: everything pointed to is a local that outlives the call.
    unsafe {
        CreateProcessAsUserW(
            token.as_ref().map(raw),
            PCWSTR(program.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            Some(environment.as_ptr().cast()),
            PCWSTR(folder.as_ptr()),
            (&raw const startup).cast(),
            &mut started,
        )?;
    }
    let (process, thread) = (Arc::new(owned(started.hProcess)), owned(started.hThread));
    let child = Child { id: started.dwProcessId, process: process.clone(), job };
    // SAFETY: handles of the process just made, which has not run yet.
    let limited = unsafe { AssignProcessToJobObject(raw(&child.job), raw(&*child.process)) };
    if let Err(e) = limited {
        // SAFETY: as above. It is in no job, so it has to be ended by itself.
        let _ = unsafe { windows::Win32::System::Threading::TerminateProcess(raw(&*child.process), 1) };
        return Err(e);
    }
    // SAFETY: as above.
    unsafe { ResumeThread(raw(&thread)) };
    Ok((child, Input { line: File::from(to_helper), helper: process }, File::from(from_helper)))
}

fn job(memory: u64) -> Attempt<OwnedHandle> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT(
        JOB_OBJECT_LIMIT_PROCESS_MEMORY.0
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS.0
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION.0
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.0,
    );
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = usize::try_from(memory).unwrap_or(usize::MAX);
    let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS { UIRestrictionsClass: NO_UI };
    // SAFETY: each class of information is given its own struct and that struct's size.
    unsafe {
        let job = owned(CreateJobObjectW(None, None)?);
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )?;
        SetInformationJobObject(
            raw(&job),
            JobObjectBasicUIRestrictions,
            (&raw const ui).cast(),
            size_of_val(&ui) as u32,
        )?;
        Ok(job)
    }
}

/// A SID of the system's own, in memory of ours.
fn known(kind: WELL_KNOWN_SID_TYPE) -> Attempt<Vec<u32>> {
    // As long as any (`SECURITY_MAX_SID_SIZE`).
    let mut sid = vec![0u32; 17];
    let mut size = size_of_val(&sid[..]) as u32;
    // SAFETY: the buffer is as long as `size` says.
    unsafe { CreateWellKnownSid(kind, None, Some(PSID(sid.as_mut_ptr().cast())), &mut size)? };
    Ok(sid)
}

/// What `token` says of itself, in memory aligned for its structs.
fn about(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> Attempt<Vec<usize>> {
    let mut size = 0;
    // SAFETY: without a buffer it says how long one is, as an error; then it fills one as long.
    unsafe {
        let _ = GetTokenInformation(raw(token), class, None, 0, &mut size);
        let mut out = vec![0usize; (size as usize).div_ceil(size_of::<usize>()).max(1)];
        GetTokenInformation(raw(token), class, Some(out.as_mut_ptr().cast()), size_of_val(&out[..]) as u32, &mut size)?;
        Ok(out)
    }
}

fn own_token(access: windows::Win32::Security::TOKEN_ACCESS_MASK) -> Attempt<OwnedHandle> {
    let mut token = HANDLE::default();
    // SAFETY: fills the handle, which is ours alone.
    unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token)? };
    Ok(owned(token))
}

/// This process's token without privileges, at low integrity, and good only for what everyone,
/// the local users and this session's desktop are let in to: not for the user's own files.
fn restricted() -> Attempt<OwnedHandle> {
    let own = own_token(TOKEN_ALL_ACCESS)?;
    let mut sids =
        [known(WinWorldSid)?, known(WinBuiltinUsersSid)?, known(WinRestrictedCodeSid)?, known(WinLowLabelSid)?];
    let session = about(&own, TokenLogonSid)?;
    let entry = |sid: &mut Vec<u32>| SID_AND_ATTRIBUTES { Sid: PSID(sid.as_mut_ptr().cast()), Attributes: 0 };
    let [world, users, code, low] = &mut sids;
    let mut entries = vec![entry(world), entry(users), entry(code)];
    // SAFETY: the buffer holds a group list, whose SIDs lie in the same buffer; the label's SID
    // outlives the call.
    unsafe {
        let session = &*session.as_ptr().cast::<TOKEN_GROUPS>();
        if session.GroupCount > 0 {
            entries.push(SID_AND_ATTRIBUTES { Sid: session.Groups[0].Sid, Attributes: 0 });
        }
        let mut token = HANDLE::default();
        CreateRestrictedToken(raw(&own), DISABLE_MAX_PRIVILEGE, None, None, Some(&entries), &mut token)?;
        let token = owned(token);
        // `SE_GROUP_INTEGRITY`.
        let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Attributes: 0x20, ..entry(low) } };
        SetTokenInformation(raw(&token), TokenIntegrityLevel, (&raw const label).cast(), size_of_val(&label) as u32)?;
        Ok(token)
    }
}

impl Child {
    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    pub(crate) fn kill(&self) {
        // SAFETY: a handle this holds.
        let _ = unsafe { TerminateJobObject(raw(&self.job), 1) };
    }

    pub(crate) fn wait(&self) {
        // SAFETY: as above.
        unsafe { WaitForSingleObject(raw(&*self.process), INFINITE) };
    }
}

pub(crate) fn send(to: &mut Input, message: &Message) -> io::Result<()> {
    let mut line = BufWriter::new(&to.line);
    line.write_all(&Frame::of(message, false).bytes())?;
    if let Some(file) = &message.file {
        let mut theirs = HANDLE::default();
        // SAFETY: the copy belongs to the helper, whose handle this holds.
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                raw(file),
                raw(&*to.helper),
                &mut theirs,
                FILE_GENERIC_READ.0,
                false,
                DUPLICATE_HANDLE_OPTIONS(0),
            )?;
        }
        line.write_all(&(theirs.0 as u64).to_le_bytes())?;
    }
    line.write_all(&message.head)?;
    line.write_all(&message.body)?;
    line.flush()
}

pub(crate) fn receive(from: &mut File, most: &Bounds) -> io::Result<Option<Message>> {
    let mut first = [0];
    if from.read(&mut first)? == 0 {
        return Ok(None);
    }
    let frame = Frame::read(first[0], from, most)?;
    let mut file = None;
    if frame.has_file {
        let mut handle = [0; 8];
        from.read_exact(&mut handle)?;
        // SAFETY: the app made the handle in this process and tells of it once.
        file = Some(unsafe { File::from_raw_handle(u64::from_le_bytes(handle) as usize as *mut c_void) });
    }
    Ok(Some(Message { file, ..frame.message(from)? }))
}

/// The helper's ends of its lines, with whatever a library prints sent elsewhere.
pub(crate) fn take_lines() -> io::Result<(File, File)> {
    // SAFETY: the helper was started with these three, and nothing else closes them.
    unsafe {
        let input = File::from_raw_handle(io::stdin().as_raw_handle());
        let output = File::from_raw_handle(io::stdout().as_raw_handle());
        SetStdHandle(STD_OUTPUT_HANDLE, HANDLE(io::stderr().as_raw_handle()))?;
        SetStdHandle(STD_ERROR_HANDLE, HANDLE(io::stderr().as_raw_handle()))?;
        Ok((input, output))
    }
}

/// The job has the limit, set before the helper ran.
pub(crate) fn limit_memory(_: u64) {}

/// The app's deadline ends a helper, and its job ends it with the app.
pub(crate) fn limit_time() {}

/// Gives up what the helper no longer needs, and makes sure it runs in its cage.
/// Its lines are the only handles of the app's it was started with.
pub(crate) fn confine(_: &File, _: &File) -> Result<(), String> {
    let set = |policy: PROCESS_MITIGATION_POLICY, flags: u32| {
        // SAFETY: each of these policies is one word of flags.
        unsafe { SetProcessMitigationPolicy(policy, (&raw const flags).cast(), size_of_val(&flags)) }
    };
    let caged = || -> Attempt<bool> {
        // No code made at run time, no hooks, no libraries from another machine or of low integrity.
        set(ProcessDynamicCodePolicy, 1)?;
        set(ProcessExtensionPointDisablePolicy, 1)?;
        set(ProcessImageLoadPolicy, 3)?;
        let token = own_token(TOKEN_QUERY)?;
        if about(&token, TokenIsAppContainer)?[0] as u32 != 0 {
            return Ok(true);
        }
        WEAK.store(true, Ordering::Relaxed);
        let label = about(&token, TokenIntegrityLevel)?;
        // SAFETY: the buffer holds a label, whose SID lies in the same buffer and has at least
        // the one number that is its level.
        unsafe {
            let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            let last = u32::from(*GetSidSubAuthorityCount(sid)).saturating_sub(1);
            Ok(*GetSidSubAuthority(sid, last) <= LOW)
        }
    };
    match caged() {
        Ok(true) => Ok(()),
        Ok(false) => Err("the helper runs with the app's rights".to_owned()),
        Err(e) => Err(e.message()),
    }
}

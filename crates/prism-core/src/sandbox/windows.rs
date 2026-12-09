//! Prism's own sandbox on Windows: the agent and everything it starts run with a cut-down token
//! at low integrity level, inside a job object that ends the whole tree when the launcher goes.
//! Low-integrity processes cannot write anything labelled medium (the default for every file and
//! registry key of the user), so the workspace, Prism's cache and the granted folders are
//! relabelled low while the sandbox uses them (see [`super::labels`]). No admin rights, no new
//! account.
//!
//! The token code follows OpenAI Codex `codex-rs/windows-sandbox-rs` (token.rs), Apache-2.0; see
//! `crates/prism-core/NOTICE`.

use super::launch::LaunchOpts;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::SystemServices::{
    SYSTEM_MANDATORY_LABEL_NO_READ_UP, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};
use windows_sys::Win32::System::Threading::*;

type R<T> = Result<T, String>;

const SE_GROUP_INTEGRITY: u32 = 0x20;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const OI_CI: u32 = 0x1 | 0x2; // OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
const INHERIT_ONLY: u32 = 0x8;
const INHERITED_ACE: u32 = 0x10;
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;
const MEDIUM_IL: &str = "S-1-16-8192";
const LOW_IL: &str = "S-1-16-4096";
/// The integrity RIDs.
pub const LOW_RID: u32 = 0x1000;
pub const MEDIUM_RID: u32 = 0x2000;

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn last(what: &str) -> String {
    format!("{what} failed: {}", std::io::Error::last_os_error())
}

/// A SID from its string form, freed on drop.
struct Sid(PSID);
impl Sid {
    fn parse(s: &str) -> R<Sid> {
        let mut p: PSID = null_mut();
        if unsafe { ConvertStringSidToSidW(wide(s).as_ptr(), &mut p) } == 0 {
            return Err(last(&format!("ConvertStringSidToSidW({s})")));
        }
        Ok(Sid(p))
    }
}
impl Drop for Sid {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0 as _) };
    }
}

fn token_info(tok: HANDLE, class: TOKEN_INFORMATION_CLASS) -> R<Vec<u8>> {
    let mut len = 0u32;
    unsafe { GetTokenInformation(tok, class, null_mut(), 0, &mut len) };
    let mut buf = vec![0u8; len as usize];
    if unsafe { GetTokenInformation(tok, class, buf.as_mut_ptr() as _, len, &mut len) } == 0 {
        return Err(last("GetTokenInformation"));
    }
    Ok(buf)
}

/// Copy of the logon SID of `tok` (the group with SE_GROUP_LOGON_ID), if any.
fn logon_sid(tok: HANDLE) -> R<Option<Vec<u8>>> {
    let buf = token_info(tok, TokenGroups)?;
    let tg = buf.as_ptr() as *const TOKEN_GROUPS;
    let n = unsafe { (*tg).GroupCount } as usize;
    let groups = unsafe { std::slice::from_raw_parts((*tg).Groups.as_ptr(), n) };
    for g in groups {
        if g.Attributes & SE_GROUP_LOGON_ID == SE_GROUP_LOGON_ID {
            let len = unsafe { GetLengthSid(g.Sid) } as usize;
            let bytes = unsafe { std::slice::from_raw_parts(g.Sid as *const u8, len) }.to_vec();
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

fn user_sid(tok: HANDLE) -> R<Vec<u8>> {
    let buf = token_info(tok, TokenUser)?;
    let tu = buf.as_ptr() as *const TOKEN_USER;
    let sid = unsafe { (*tu).User.Sid };
    let len = unsafe { GetLengthSid(sid) } as usize;
    Ok(unsafe { std::slice::from_raw_parts(sid as *const u8, len) }.to_vec())
}

fn set_integrity(tok: HANDLE, il: &str) -> R<()> {
    let sid = Sid::parse(il)?;
    let tml = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid.0,
            Attributes: SE_GROUP_INTEGRITY,
        },
    };
    let size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32 + unsafe { GetLengthSid(sid.0) };
    if unsafe { SetTokenInformation(tok, TokenIntegrityLevel, &tml as *const _ as _, size) } == 0 {
        return Err(last("SetTokenInformation(TokenIntegrityLevel)"));
    }
    Ok(())
}

fn explicit(sid: PSID, access: u32, mode: ACCESS_MODE, inherit: u32) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: access,
        grfAccessMode: mode,
        grfInheritance: inherit,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid as *mut u16,
        },
    }
}

/// Default DACL for objects the sandboxed processes create (pipes, events, their own
/// processes): the user, the logon SID and SYSTEM get full access. After Codex token.rs.
fn set_default_dacl(tok: HANDLE, sids: &[PSID]) -> R<()> {
    let entries: Vec<_> = sids
        .iter()
        .map(|s| explicit(*s, GENERIC_ALL, GRANT_ACCESS, 0))
        .collect();
    let mut acl: *mut ACL = null_mut();
    let rc = unsafe { SetEntriesInAclW(entries.len() as u32, entries.as_ptr(), null(), &mut acl) };
    if rc != ERROR_SUCCESS {
        return Err(format!("SetEntriesInAclW(default dacl) failed: {rc}"));
    }
    let info = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
    let ok = unsafe {
        SetTokenInformation(
            tok,
            TokenDefaultDacl,
            &info as *const _ as _,
            std::mem::size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    };
    unsafe { LocalFree(acl as _) };
    if ok == 0 {
        return Err(last("SetTokenInformation(TokenDefaultDacl)"));
    }
    Ok(())
}

/// The token the agent runs with: the caller's, with Administrators and "local admin account"
/// deny-only and no privileges beyond SeChangeNotify (what a normal user's filtered token has;
/// an elevated caller is cut down to it), at low integrity level.
fn make_token() -> R<HANDLE> {
    let mut base: HANDLE = null_mut();
    let access = TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut base) } == 0 {
        return Err(last("OpenProcessToken"));
    }
    let admins = Sid::parse("S-1-5-32-544")?;
    let local_admin = Sid::parse("S-1-5-114")?;
    let disable = [
        SID_AND_ATTRIBUTES {
            Sid: admins.0,
            Attributes: 0,
        },
        SID_AND_ATTRIBUTES {
            Sid: local_admin.0,
            Attributes: 0,
        },
    ];
    let logon = logon_sid(base);
    let user = user_sid(base);
    let mut tok: HANDLE = null_mut();
    let ok = unsafe {
        CreateRestrictedToken(
            base,
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            disable.len() as u32,
            disable.as_ptr(),
            0,
            null(),
            0,
            null(),
            &mut tok,
        )
    };
    unsafe { CloseHandle(base) };
    if ok == 0 {
        return Err(last("CreateRestrictedToken"));
    }
    let finish = || -> R<()> {
        set_integrity(tok, LOW_IL)?;
        let mut user = user?;
        let mut logon = logon?;
        let system = Sid::parse("S-1-5-18")?;
        let mut sids: Vec<PSID> = vec![user.as_mut_ptr() as _, system.0];
        if let Some(l) = logon.as_mut() {
            sids.push(l.as_mut_ptr() as _);
        }
        set_default_dacl(tok, &sids)
    };
    if let Err(e) = finish() {
        unsafe { CloseHandle(tok) };
        return Err(e);
    }
    Ok(tok)
}

/// MSVCRT-style quoting of one argument.
pub fn quote(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '\n', '"']) {
        return a.to_string();
    }
    let mut s = String::from("\"");
    let mut bs = 0;
    for c in a.chars() {
        match c {
            '\\' => bs += 1,
            '"' => {
                s.push_str(&"\\".repeat(bs * 2 + 1));
                s.push('"');
                bs = 0;
            }
            _ => {
                s.push_str(&"\\".repeat(bs));
                s.push(c);
                bs = 0;
            }
        }
    }
    s.push_str(&"\\".repeat(bs * 2));
    s.push('"');
    s
}

/// The child's environment block: ours, with temp and tool caches moved into the cache folder
/// (see [`super::launch::redirects`]).
fn env_block(o: &LaunchOpts) -> R<Vec<u16>> {
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    let tmpdir = vars
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("TMPDIR"))
        .map(|(_, v)| v.clone());
    for (k, v, dir) in super::launch::redirects(&o.cache, tmpdir.as_deref()) {
        if dir {
            std::fs::create_dir_all(&v).map_err(|e| format!("{v}: {e}"))?;
        }
        vars.retain(|(a, _)| !a.eq_ignore_ascii_case(&k));
        vars.push((k, v));
    }
    let mut b: Vec<u16> = vec![];
    for (k, v) in vars {
        b.extend(format!("{k}={v}").encode_utf16());
        b.push(0);
    }
    b.push(0);
    Ok(b)
}

fn make_job() -> R<HANDLE> {
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(last("CreateJobObjectW"));
    }
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    // No JOB_OBJECT_LIMIT_BREAKAWAY_OK / SILENT_BREAKAWAY_OK: children cannot leave the job.
    info.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    let ok = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        unsafe { CloseHandle(job) };
        return Err(last("SetInformationJobObject"));
    }
    Ok(job)
}

fn created(h: HANDLE) -> Option<u64> {
    let mut t: [FILETIME; 4] = unsafe { std::mem::zeroed() };
    let [c, e, k, u] = &mut t;
    (unsafe { GetProcessTimes(h, c, e, k, u) } != 0)
        .then_some((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64)
}

/// A handle to the process that started this launcher (Prism), to wait on: when Prism ends,
/// however it ends, the agent's tree ends with it. `None` when it is already gone (a process
/// with its id made after this one is someone else).
fn parent() -> Option<HANDLE> {
    let me = unsafe { GetCurrentProcessId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut ppid = None;
    let mut ok = unsafe { Process32FirstW(snap, &mut e) } != 0;
    while ok {
        if e.th32ProcessID == me {
            ppid = Some(e.th32ParentProcessID);
            break;
        }
        ok = unsafe { Process32NextW(snap, &mut e) } != 0;
    }
    unsafe { CloseHandle(snap) };
    let h = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            ppid?,
        )
    };
    if h.is_null() {
        return None;
    }
    match (created(h), created(unsafe { GetCurrentProcess() })) {
        (Some(p), Some(m)) if p <= m => Some(h),
        _ => {
            unsafe { CloseHandle(h) };
            None
        }
    }
}

/// Run `o.argv` in the sandbox and wait for it: the low-integrity token, the job (killing this
/// launcher, or this launcher exiting, ends every process the agent started) and the redirected
/// environment. The folders must already carry their labels ([`super::labels::sync`]). Returns
/// the program's exit code.
pub fn exec(o: &LaunchOpts) -> R<u32> {
    if o.argv.is_empty() {
        return Err("nothing to run".into());
    }
    let tok = make_token()?;
    let job = match make_job() {
        Ok(j) => j,
        Err(e) => {
            unsafe { CloseHandle(tok) };
            return Err(e);
        }
    };
    let close = || unsafe {
        CloseHandle(job);
        CloseHandle(tok);
    };
    let mut env = match env_block(o) {
        Ok(e) => e,
        Err(e) => {
            close();
            return Err(e);
        }
    };
    let mut line: Vec<u16> = o
        .argv
        .iter()
        .map(|a| quote(a))
        .collect::<Vec<_>>()
        .join(" ")
        .encode_utf16()
        .collect();
    line.push(0);
    let cwd = wide(&o.ws);
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.dwFlags = STARTF_USESTDHANDLES;
    unsafe {
        si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
        si.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
        si.hStdError = GetStdHandle(STD_ERROR_HANDLE);
        for h in [si.hStdInput, si.hStdOutput, si.hStdError] {
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
            }
        }
    }
    let mut flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT;
    if unsafe { GetConsoleWindow() }.is_null() {
        // A launcher without a console (the window app) must not open one for the agent.
        flags |= CREATE_NO_WINDOW;
    }
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessAsUserW(
            tok,
            null(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            flags,
            env.as_mut_ptr() as *const c_void,
            cwd.as_ptr(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        let e = last(&format!("starting {}", o.argv[0]));
        close();
        return Err(e);
    }
    if unsafe { AssignProcessToJobObject(job, pi.hProcess) } == 0 {
        let e = last("AssignProcessToJobObject");
        unsafe {
            TerminateProcess(pi.hProcess, 125);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        close();
        return Err(e);
    }
    unsafe { ResumeThread(pi.hThread) };
    let mut code = 0u32;
    match parent() {
        Some(p) => {
            let both = [pi.hProcess, p];
            let r = unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) };
            unsafe { CloseHandle(p) };
            if r == WAIT_OBJECT_0 + 1 {
                // Prism is gone: so is everything the agent started.
                unsafe { TerminateJobObject(job, 1) };
                code = 1;
            } else {
                unsafe { GetExitCodeProcess(pi.hProcess, &mut code) };
            }
        }
        None => {
            unsafe { WaitForSingleObject(pi.hProcess, INFINITE) };
            unsafe { GetExitCodeProcess(pi.hProcess, &mut code) };
        }
    }
    unsafe {
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
    // KILL_ON_JOB_CLOSE: whatever the agent left running ends here.
    close();
    Ok(code)
}

/// Whether this machine can make the sandbox's token (a few microseconds, no process started).
pub fn token_works() -> R<()> {
    let tok = make_token()?;
    unsafe { CloseHandle(tok) };
    Ok(())
}

/// The label a path gets. Every label is an explicit ACE of the path itself, which beats the
/// label it would inherit (protecting the SACL instead would need SeSecurityPrivilege).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    /// No label of its own: it inherits its parent's (or none, which means medium, readable).
    Inherit,
    /// Low: the sandbox may read and write here.
    Low,
    /// Medium: the sandbox may read but not write. `no_read`: not read either. `children_only`:
    /// the folder itself stays readable (its name, its list), only what is inside is shut, so
    /// tools can walk through it to an open folder further down.
    Medium { no_read: bool, children_only: bool },
}

/// What a label reads as on disk: (integrity RID, policy mask, children only).
pub fn label_parts(label: Label) -> Option<(u32, u32, bool)> {
    match label {
        Label::Inherit => None,
        Label::Low => Some((LOW_RID, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP, false)),
        Label::Medium {
            no_read,
            children_only,
        } => Some((
            MEDIUM_RID,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP
                | if no_read {
                    SYSTEM_MANDATORY_LABEL_NO_READ_UP
                } else {
                    0
                },
            children_only,
        )),
    }
}

/// Give `path` its label. A folder passes it on to what it holds (inheritable ACE; Windows walks
/// the tree itself and leaves alone what has a label of its own).
pub fn set_label(path: &Path, label: Label) -> R<()> {
    let dir = path.is_dir();
    let mut buf = vec![0u8; 256];
    let acl = buf.as_mut_ptr() as *mut ACL;
    if unsafe { InitializeAcl(acl, buf.len() as u32, ACL_REVISION) } == 0 {
        return Err(last("InitializeAcl"));
    }
    if let Some((rid, policy, children_only)) = label_parts(label) {
        let inherit = match (dir, children_only) {
            (false, _) => 0,
            (true, false) => OI_CI,
            (true, true) => OI_CI | INHERIT_ONLY,
        };
        let sid = Sid::parse(if rid == LOW_RID { LOW_IL } else { MEDIUM_IL })?;
        if unsafe { AddMandatoryAce(acl, ACL_REVISION, inherit, policy, sid.0) } == 0 {
            return Err(last("AddMandatoryAce"));
        }
    }
    let w = wide(path);
    let rc = unsafe {
        SetNamedSecurityInfoW(
            w.as_ptr() as *mut u16,
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null(),
            acl,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!(
            "could not set the integrity label of {}: {}",
            path.display(),
            std::io::Error::from_raw_os_error(rc as i32)
        ));
    }
    Ok(())
}

/// The label `path` has of its own (not inherited): (integrity RID, policy mask, children only).
pub fn own_label(path: &Path) -> R<Option<(u32, u32, bool)>> {
    let w = wide(path);
    let mut sacl: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let rc = unsafe {
        GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sacl,
            &mut sd,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!(
            "could not read the integrity label of {}: {}",
            path.display(),
            std::io::Error::from_raw_os_error(rc as i32)
        ));
    }
    let mut out = None;
    if !sacl.is_null() {
        let n = unsafe { (*sacl).AceCount };
        for i in 0..n {
            let mut ace: *mut c_void = null_mut();
            if unsafe { GetAce(sacl, i as u32, &mut ace) } == 0 {
                continue;
            }
            let hdr = ace as *const ACE_HEADER;
            let (kind, flags) = unsafe { ((*hdr).AceType, (*hdr).AceFlags as u32) };
            if kind != SYSTEM_MANDATORY_LABEL_ACE_TYPE || flags & INHERITED_ACE != 0 {
                continue;
            }
            let m = ace as *const SYSTEM_MANDATORY_LABEL_ACE;
            let sid = unsafe { std::ptr::addr_of!((*m).SidStart) } as PSID;
            let count = unsafe { *GetSidSubAuthorityCount(sid) };
            if count > 0 {
                let rid = unsafe { *GetSidSubAuthority(sid, count as u32 - 1) };
                out = Some((rid, unsafe { (*m).Mask }, flags & INHERIT_ONLY != 0));
            }
            break;
        }
    }
    unsafe { LocalFree(sd as _) };
    Ok(out)
}

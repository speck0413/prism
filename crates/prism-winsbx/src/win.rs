//! The Windows half of the spike. Token and ACL code follows OpenAI Codex
//! codex-rs/windows-sandbox-rs (token.rs, acl.rs, cap.rs), Apache-2.0; see ../NOTICE.

use crate::{Mech, Opts};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;

type R<T> = Result<T, String>;

const SE_GROUP_INTEGRITY: u32 = 0x20;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const FILE_GENERIC_READ: u32 = 0x0012_0089;
const FILE_GENERIC_WRITE: u32 = 0x0012_0116;
const FILE_GENERIC_EXECUTE: u32 = 0x0012_00A0;
const DELETE: u32 = 0x0001_0000;
const FILE_DELETE_CHILD: u32 = 0x40;
const OI_CI: u32 = 0x1 | 0x2; // OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
const MEDIUM_IL: &str = "S-1-16-8192";
const LOW_IL: &str = "S-1-16-4096";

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

/// The per-workspace capability SID: S-1-5-21-a-b-c-d from an FNV-1a hash of the canonical
/// workspace path (Codex cap.rs uses the same SID shape with random parts). The same workspace
/// always gets the same SID, so its ACE is reused and `undo` can find it.
pub fn cap_sid(ws: &Path) -> String {
    let key = ws.to_string_lossy().to_lowercase();
    let mut parts = [0u32; 4];
    for (i, p) in parts.iter_mut().enumerate() {
        let mut h: u32 = 0x811c_9dc5 ^ (i as u32).wrapping_mul(0x9e37_79b9);
        for b in format!("prism-winsbx:{i}:{key}").bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        *p = h;
    }
    format!("S-1-5-21-{}-{}-{}-{}", parts[0], parts[1], parts[2], parts[3])
}

fn canon(p: &Path) -> R<PathBuf> {
    std::fs::create_dir_all(p).map_err(|e| format!("creating {}: {e}", p.display()))?;
    let c = std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()))?;
    // drop the \\?\ prefix: icacls and some tools do not take verbatim paths
    let s = c.to_string_lossy();
    Ok(PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()))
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
/// processes): the user, the logon SID and the capability SID get full access. Without it,
/// a write-restricted process cannot open its own objects for write (the restricted pass
/// of the access check finds no restricting SID in the default DACL). After Codex token.rs.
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

/// Add (or with `revoke`, remove) an inheritable read/write/delete allow ACE for `sid` on `path`.
/// SetNamedSecurityInfoW propagates the inherited ACE to what is already inside. After Codex acl.rs.
fn file_ace(path: &Path, sid: PSID, revoke: bool) -> R<()> {
    let w = wide(path);
    let mut dacl: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let rc = unsafe {
        GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!("GetNamedSecurityInfoW({}) failed: {rc}", path.display()));
    }
    let e = if revoke {
        explicit(sid, 0, REVOKE_ACCESS, 0)
    } else {
        explicit(
            sid,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE | FILE_DELETE_CHILD,
            SET_ACCESS,
            OI_CI,
        )
    };
    let mut new: *mut ACL = null_mut();
    let rc = unsafe { SetEntriesInAclW(1, &e, dacl, &mut new) };
    unsafe { LocalFree(sd as _) };
    if rc != ERROR_SUCCESS {
        return Err(format!("SetEntriesInAclW({}) failed: {rc}", path.display()));
    }
    let rc = unsafe {
        SetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new,
            null(),
        )
    };
    unsafe { LocalFree(new as _) };
    if rc != ERROR_SUCCESS {
        return Err(format!("SetNamedSecurityInfoW({}) failed: {rc}", path.display()));
    }
    Ok(())
}

/// Relabel a folder tree (spike: through icacls; productised it is one SetNamedSecurityInfoW
/// with LABEL_SECURITY_INFORMATION plus a tree walk).
fn label(path: &Path, level: &str) -> R<()> {
    let out = std::process::Command::new("icacls")
        .arg(path)
        .args(["/setintegritylevel", &format!("(OI)(CI){level}"), "/T", "/C", "/Q"])
        .output()
        .map_err(|e| format!("icacls: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "icacls {} /setintegritylevel {level}: {}{}",
            path.display(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

/// Build the token the child runs with.
fn make_token(mech: Mech, cap: &Sid) -> R<HANDLE> {
    let mut base: HANDLE = null_mut();
    let access = TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut base) } == 0 {
        return Err(last("OpenProcessToken"));
    }
    // An elevated caller (the VM's ssh session is) is cut down to what a normal user's
    // filtered token has: Administrators and "local admin account" deny-only, no privileges
    // beyond SeChangeNotify, integrity medium (A) or low (B).
    let admins = Sid::parse("S-1-5-32-544")?;
    let local_admin = Sid::parse("S-1-5-114")?;
    let disable = [
        SID_AND_ATTRIBUTES { Sid: admins.0, Attributes: 0 },
        SID_AND_ATTRIBUTES { Sid: local_admin.0, Attributes: 0 },
    ];
    let mut logon = logon_sid(base)?;
    let mut user = user_sid(base)?;
    let everyone = Sid::parse("S-1-1-0")?;
    let mut restrict: Vec<SID_AND_ATTRIBUTES> = vec![];
    let mut flags = DISABLE_MAX_PRIVILEGE | LUA_TOKEN;
    if mech == Mech::Restricted {
        // Codex order: capabilities, logon, Everyone.
        restrict.push(SID_AND_ATTRIBUTES { Sid: cap.0, Attributes: 0 });
        if let Some(l) = logon.as_mut() {
            restrict.push(SID_AND_ATTRIBUTES { Sid: l.as_mut_ptr() as _, Attributes: 0 });
        }
        restrict.push(SID_AND_ATTRIBUTES { Sid: everyone.0, Attributes: 0 });
        // Tried and dropped: adding RESTRICTED (S-1-5-12) as Chromium does. It does not help the
        // real blocker, named pipes: NPFS gives a pipe created with no security descriptor
        // full access for the token owner (the user) and only read for Everyone, so a
        // write-restricted process cannot open its own pipe for writing (libuv stdio pipes:
        // node spawn EPERM; MSYS bash: "couldn't create signal pipe, Win32 error 5"). Only a
        // separate sandbox account fixes that (Codex, srt), which needs an elevated setup.
        flags |= WRITE_RESTRICTED;
    }
    let mut tok: HANDLE = null_mut();
    let ok = unsafe {
        CreateRestrictedToken(
            base,
            flags,
            disable.len() as u32,
            disable.as_ptr(),
            0,
            null(),
            restrict.len() as u32,
            if restrict.is_empty() { null() } else { restrict.as_ptr() },
            &mut tok,
        )
    };
    unsafe { CloseHandle(base) };
    if ok == 0 {
        return Err(last("CreateRestrictedToken"));
    }
    set_integrity(tok, if mech == Mech::LowIl { LOW_IL } else { MEDIUM_IL })?;
    let mut dacl_sids: Vec<PSID> = vec![user.as_mut_ptr() as _, cap.0];
    if let Some(l) = logon.as_mut() {
        dacl_sids.push(l.as_mut_ptr() as _);
    } else {
        eprintln!("prism-winsbx: note: token has no logon SID");
    }
    let system = Sid::parse("S-1-5-18")?;
    dacl_sids.push(system.0);
    set_default_dacl(tok, &dacl_sids)?;
    Ok(tok)
}

/// MSVCRT-style quoting of one argument.
fn quote(a: &str) -> String {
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

/// Environment of the child: ours, with tool caches and temp moved into the granted cache dir.
fn env_block(o: &Opts, cache: &Path) -> R<Vec<u16>> {
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    if o.env {
        let sub = |n: &str| -> R<String> {
            let p = cache.join(n);
            std::fs::create_dir_all(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            Ok(p.display().to_string())
        };
        let tmp = sub("tmp")?;
        let set = [
            ("TMP", tmp.clone()),
            ("TEMP", tmp.clone()),
            ("TMPDIR", tmp),
            ("npm_config_cache", sub("npm")?),
            ("npm_config_update_notifier", "false".into()),
            ("CARGO_HOME", sub("cargo")?),
            ("PIP_CACHE_DIR", sub("pip")?),
            ("PI_CODING_AGENT_DIR", sub("pi")?),
            ("XDG_CACHE_HOME", sub("xdg-cache")?),
            ("PRISM_SANDBOX", format!("{:?}", o.mech).to_lowercase()),
        ];
        for (k, v) in set {
            vars.retain(|(a, _)| !a.eq_ignore_ascii_case(k));
            vars.push((k.to_string(), v));
        }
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
        return Err(last("SetInformationJobObject"));
    }
    Ok(job)
}

fn active_processes(job: HANDLE) -> u32 {
    let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            &mut info as *mut _ as _,
            std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            null_mut(),
        )
    };
    if ok == 0 { 0 } else { info.ActiveProcesses }
}

fn prepare(o: &Opts, dirs: &[PathBuf], cap: &Sid, undo: bool) -> R<()> {
    for d in dirs {
        match o.mech {
            Mech::Restricted => file_ace(d, cap.0, undo)?,
            Mech::LowIl => label(d, if undo { "medium" } else { "low" })?,
            Mech::Plain => {}
        }
    }
    // Read-only islands inside the writable folders: back to medium (B), or a deny-write ACE
    // would be needed for A (not done in the spike).
    if !undo && o.mech == Mech::LowIl {
        for r in &o.readonly {
            if r.exists() {
                label(r, "medium")?;
            }
        }
    }
    Ok(())
}

fn run(o: &Opts, cache: &Path, cap: &Sid) -> R<u32> {
    if o.argv.is_empty() {
        return Err("nothing to run (give -- PROGRAM ARGS)".into());
    }
    let tok = make_token(o.mech, cap)?;
    let job = make_job()?;
    let mut env = env_block(o, cache)?;
    let mut line: Vec<u16> = o.argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ").encode_utf16().collect();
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
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessAsUserW(
            tok,
            null(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            env.as_mut_ptr() as *const c_void,
            cwd.as_ptr(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(last(&format!("CreateProcessAsUserW({})", o.argv[0])));
    }
    if unsafe { AssignProcessToJobObject(job, pi.hProcess) } == 0 {
        let e = last("AssignProcessToJobObject");
        unsafe { TerminateProcess(pi.hProcess, 125) };
        return Err(e);
    }
    unsafe { ResumeThread(pi.hThread) };
    unsafe { WaitForSingleObject(pi.hProcess, INFINITE) };
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(pi.hProcess, &mut code) };
    let left = active_processes(job);
    if left > 0 {
        eprintln!("prism-winsbx: ending {left} leftover process(es) of the job");
    }
    unsafe {
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        CloseHandle(job); // KILL_ON_JOB_CLOSE: every process still in the job ends here
        CloseHandle(tok);
    }
    Ok(code)
}

pub fn main(o: &Opts) -> R<u32> {
    let ws = canon(&o.ws)?;
    let sid_s = cap_sid(&ws);
    if o.cmd == "sid" {
        println!("{sid_s}");
        return Ok(0);
    }
    if o.cache.as_os_str().is_empty() {
        return Err("--cache DIR is needed".into());
    }
    let cache = canon(&o.cache)?;
    let mut dirs = vec![ws.clone(), cache.clone()];
    for g in &o.grants {
        dirs.push(canon(g)?);
    }
    let cap = Sid::parse(&sid_s)?;
    let o2 = Opts { ws: ws.clone(), cache: cache.clone(), grants: vec![], readonly: o.readonly.clone(), argv: o.argv.clone(), cmd: o.cmd.clone(), env: o.env, mech: o.mech };
    match o.cmd.as_str() {
        "undo" => prepare(&o2, &dirs, &cap, true).map(|_| 0),
        "prepare" => prepare(&o2, &dirs, &cap, false).map(|_| 0),
        "run" => {
            prepare(&o2, &dirs, &cap, false)?;
            run(&o2, &cache, &cap)
        }
        other => Err(format!("unknown command {other}")),
    }
}

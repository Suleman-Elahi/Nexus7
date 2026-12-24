//! Checking the user's login password with PAM, loaded at run time so that building needs no
//! development package.
use anyhow::{Result, bail};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    process::Command,
};

const PAM_SUCCESS: c_int = 0;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;

#[repr(C)]
struct Message {
    style: c_int,
    text: *const c_char,
}

#[repr(C)]
struct Response {
    text: *mut c_char,
    retcode: c_int,
}

#[repr(C)]
struct Conv {
    conv: unsafe extern "C" fn(c_int, *mut *const Message, *mut *mut Response, *mut c_void) -> c_int,
    data: *mut c_void,
}

type Start = unsafe extern "C" fn(*const c_char, *const c_char, *const Conv, *mut *mut c_void) -> c_int;
type Step = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;

struct Pam {
    start: Start,
    authenticate: Step,
    end: Step,
}

fn load() -> Result<Pam> {
    // SAFETY: the names and signatures are those of Linux-PAM's public interface; the library
    // stays loaded for the life of the process.
    unsafe {
        let lib = libc::dlopen(c"libpam.so.0".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            bail!("libpam is missing");
        }
        let get = |name: &CStr| {
            let p = libc::dlsym(lib, name.as_ptr());
            if p.is_null() { bail!("libpam has no {name:?}") } else { Ok(p) }
        };
        Ok(Pam {
            start: std::mem::transmute::<*mut c_void, Start>(get(c"pam_start")?),
            authenticate: std::mem::transmute::<*mut c_void, Step>(get(c"pam_authenticate")?),
            end: std::mem::transmute::<*mut c_void, Step>(get(c"pam_end")?),
        })
    }
}

/// Answers every hidden prompt with the password. PAM frees what is returned.
unsafe extern "C" fn answer(n: c_int, messages: *mut *const Message, out: *mut *mut Response, data: *mut c_void) -> c_int {
    if !(1..=32).contains(&n) {
        return PAM_CONV_ERR;
    }
    // SAFETY: PAM passes `n` messages and expects a calloc'd array of as many responses;
    // `data` is the NUL-terminated password given to pam_start.
    unsafe {
        let replies = libc::calloc(n as usize, size_of::<Response>()).cast::<Response>();
        if replies.is_null() {
            return PAM_CONV_ERR;
        }
        for i in 0..n as usize {
            if (**messages.add(i)).style == PAM_PROMPT_ECHO_OFF {
                (*replies.add(i)).text = libc::strdup(data.cast());
            }
        }
        *out = replies;
    }
    PAM_SUCCESS
}

pub fn user() -> String {
    // SAFETY: the record is copied before any other lookup on this thread.
    unsafe {
        let p = libc::getpwuid(libc::getuid());
        if p.is_null() { crate::util::user() } else { CStr::from_ptr((*p).pw_name).to_string_lossy().into_owned() }
    }
}

/// Fails when a locked screen could never be opened again.
pub fn can_lock() -> Result<()> {
    load()?;
    // "name L ..." is an account without a usable password.
    let out = Command::new("passwd").arg("-S").env("LC_ALL", "C").output();
    if out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().nth(1) == Some("L")) {
        bail!("this account has no password; set one with `passwd` first");
    }
    Ok(())
}

/// Slow on failure by design of PAM, so call it from a thread.
pub fn verify(user: &str, password: &str) -> bool {
    let (Ok(pam), Ok(user), Ok(password)) = (load(), CString::new(user), CString::new(password)) else { return false };
    let service = if Path::new("/etc/pam.d/nexus7").exists() { c"nexus7" } else { c"login" };
    let conv = Conv { conv: answer, data: password.as_ptr().cast_mut().cast() };
    let mut handle = std::ptr::null_mut();
    // SAFETY: all pointers outlive the calls and the handle is ended exactly once.
    let ok = unsafe {
        if (pam.start)(service.as_ptr(), user.as_ptr(), &conv, &mut handle) != PAM_SUCCESS {
            return false;
        }
        let result = (pam.authenticate)(handle, 0);
        (pam.end)(handle, result);
        result == PAM_SUCCESS
    };
    let mut bytes = password.into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
    ok
}

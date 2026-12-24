use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Broken-down local time.
pub fn local_time(secs: i64) -> libc::tm {
    // SAFETY: `tm` is plain data and both pointers are valid for the call.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        tm
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];
pub const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

pub fn clock(h24: bool, seconds: bool) -> String {
    let t = local_time(now());
    let sec = if seconds { format!(":{:02}", t.tm_sec) } else { String::new() };
    if h24 {
        format!("{:02}:{:02}{sec}", t.tm_hour, t.tm_min)
    } else {
        let h = if t.tm_hour % 12 == 0 { 12 } else { t.tm_hour % 12 };
        format!("{h}:{:02}{sec} {}", t.tm_min, if t.tm_hour < 12 { "AM" } else { "PM" })
    }
}

pub fn date() -> String {
    let t = local_time(now());
    format!("{}, {} {}", DAYS[t.tm_wday as usize], &MONTHS[t.tm_mon as usize][..3], t.tm_mday)
}

pub fn human(bytes: u64) -> String {
    let mut v = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if v < 1024.0 || unit == "TB" {
            return if unit == "B" { format!("{bytes} B") } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.0;
    }
    unreachable!()
}

/// Path of this program. After an upgrade the kernel marks the running file as deleted,
/// while the new version sits at the same path.
pub fn own_path() -> String {
    let p = std::env::current_exe().map_or_else(|_| "nexus7".into(), |p| p.to_string_lossy().into_owned());
    p.strip_suffix(" (deleted)").map(String::from).unwrap_or(p)
}

pub fn which(cmd: &str) -> Option<PathBuf> {
    let ok = |p: &Path| p.is_file() && is_executable(p);
    if cmd.contains('/') {
        return Some(PathBuf::from(cmd)).filter(|p| ok(p));
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(cmd)).find(|p| ok(p))
}

pub fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map_or_else(|_| "nexus-7".into(), |s| s.trim().into())
}

pub fn user() -> String {
    std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_else(|_| "nexus".into())
}

/// Runs a helper in the background and discards its output.
pub fn run_quiet(cmd: &str, args: &[&str]) {
    if let Ok(mut child) =
        Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    {
        std::thread::spawn(move || child.wait());
    }
}

/// Splits a command line on whitespace, honouring quotes and backslashes.
pub fn split_command(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur: Option<String> = None;
    let mut quote = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', q) if q != Some('\'') => {
                if let Some(n) = chars.next() {
                    cur.get_or_insert_default().push(n);
                }
            }
            (c, Some(q)) if c == q => quote = None,
            ('"' | '\'', None) => {
                quote = Some(c);
                cur.get_or_insert_default();
            }
            (c, None) if c.is_whitespace() => out.extend(cur.take()),
            (c, _) => cur.get_or_insert_default().push(c),
        }
    }
    out.extend(cur);
    out
}

pub fn tilde(p: &Path) -> String {
    match p.strip_prefix(crate::config::home()) {
        Ok(r) if r.as_os_str().is_empty() => "~".into(),
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Expands a leading `~`.
pub fn expand(s: &str) -> PathBuf {
    match s.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            crate::config::home().join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quoted_commands() {
        assert_eq!(split_command(r#"a "b c" 'd "e' f\ g """#), ["a", "b c", "d \"e", "f g", ""]);
        assert!(split_command("  ").is_empty());
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(13_002_342), "12.4 MB");
    }
}

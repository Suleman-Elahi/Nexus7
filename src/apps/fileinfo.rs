//! Descriptions of files for the file manager's columns and status bar.
use crate::util;
use std::{
    ffi::CStr,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};

/// What kind of thing a file is, judged by its name.
pub fn kind(p: &Path, dir: bool, executable: bool) -> String {
    if dir {
        return "Folder".into();
    }
    let e = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let group = match e.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" => "image",
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" | "wma" => "audio",
        "mp4" | "mkv" | "webm" | "avi" | "mov" | "m4v" | "mpg" | "mpeg" | "ogv" => "video",
        "zip" | "tar" | "gz" | "tgz" | "xz" | "txz" | "bz2" | "tbz2" | "zst" | "7z" | "rar" | "jar" => "archive",
        "pdf" | "odt" | "doc" | "docx" => "document",
        "ods" | "xls" | "xlsx" | "csv" => "sheet",
        "rs" | "py" | "c" | "h" | "cpp" | "hpp" | "js" | "ts" | "go" | "java" | "lua" | "sql" | "css" => "source",
        "sh" => "script",
        "html" | "htm" | "xhtml" => "page",
        "txt" | "md" | "log" | "rst" => "text",
        "deb" | "rpm" | "appimage" => "package",
        "iso" | "img" => "disk image",
        _ => "",
    };
    match (group, e.is_empty()) {
        ("", true) if executable => "Program".into(),
        ("", true) => "File".into(),
        ("", false) => format!("{} file", e.to_uppercase()),
        _ => format!("{} {group}", e.to_uppercase()),
    }
}

pub fn date(secs: i64) -> String {
    let t = util::local_time(secs);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min)
}

/// `rwxr-xr-x`, with the set-id and sticky bits shown as `ls` does.
fn permissions(mode: u32) -> String {
    let mut s = String::new();
    for (shift, special, letter) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bits = mode >> shift;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(match (mode & special != 0, bits & 1 != 0) {
            (true, true) => letter,
            (true, false) => letter.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    s
}

fn owner(uid: u32, gid: u32) -> String {
    // SAFETY: the records are read at once, before any other lookup on this thread.
    let user = unsafe {
        let p = libc::getpwuid(uid);
        (!p.is_null()).then(|| CStr::from_ptr((*p).pw_name).to_string_lossy().into_owned())
    };
    // SAFETY: as above.
    let group = unsafe {
        let g = libc::getgrgid(gid);
        (!g.is_null()).then(|| CStr::from_ptr((*g).gr_name).to_string_lossy().into_owned())
    };
    format!("{}:{}", user.unwrap_or_else(|| uid.to_string()), group.unwrap_or_else(|| gid.to_string()))
}

/// The facts shown for one selected item that are too costly to gather for every entry.
pub struct Info {
    pub permissions: String,
    pub owner: String,
    pub link: Option<String>,
    /// Number of items, for a folder that can be read.
    pub items: Option<usize>,
}

impl Info {
    pub fn read(p: &Path) -> Info {
        let meta = p.metadata().or_else(|_| p.symlink_metadata()).ok();
        Info {
            permissions: meta.as_ref().map(|m| permissions(m.permissions().mode())).unwrap_or_default(),
            owner: meta.as_ref().map(|m| owner(m.uid(), m.gid())).unwrap_or_default(),
            link: fs::read_link(p).ok().map(|t| t.to_string_lossy().into_owned()),
            items: meta.filter(|m| m.is_dir()).and_then(|_| fs::read_dir(p).ok()).map(Iterator::count),
        }
    }
}

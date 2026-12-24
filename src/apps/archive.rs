//! Unpacking and packing archives with libarchive's `bsdtar`.
use super::files::free_name;
use crate::util;
use anyhow::{Context, Result, bail};
use std::{
    fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

/// Suffixes that can be unpacked, longest first so that `.tar.gz` wins over `.gz`.
const SUFFIXES: &[&str] = &[
    ".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tgz", ".txz", ".tbz2", ".zip", ".tar", ".7z", ".rar", ".iso",
    ".jar", ".gz", ".xz", ".bz2", ".zst",
];
/// Suffixes that can be created.
const PACK: &[&str] = &[".zip", ".tar.gz", ".tgz", ".tar.xz", ".tar.zst", ".tar", ".7z"];

fn suffix(p: &Path) -> Option<&'static str> {
    let name = p.file_name()?.to_string_lossy().to_lowercase();
    SUFFIXES.iter().copied().find(|s| name.len() > s.len() && name.ends_with(s))
}

pub fn is_archive(p: &Path) -> bool {
    suffix(p).is_some()
}

/// The archive's name without its suffix: the folder it unpacks into.
pub fn stem(p: &Path) -> String {
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let cut = suffix(p).map_or(0, str::len);
    name.get(..name.len() - cut).unwrap_or(&name).to_string()
}

fn run(mut cmd: Command) -> Result<()> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    // Without a controlling terminal a password protected archive fails instead of waiting
    // for a password on the console.
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    };
    let out = cmd.stdin(Stdio::null()).stderr(Stdio::piped()).output().with_context(|| format!("starting {program}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it failed");
        bail!("{}", last.trim());
    }
    Ok(())
}

fn need_bsdtar() -> Result<()> {
    if util::which("bsdtar").is_none() {
        bail!("bsdtar is missing; install libarchive-tools (Debian, Ubuntu) or libarchive (Arch)");
    }
    Ok(())
}

/// A hidden folder in `dir` to work in, so that a failure leaves nothing half done behind.
fn scratch(dir: &Path) -> Result<PathBuf> {
    static N: AtomicU32 = AtomicU32::new(0);
    let tmp = dir.join(format!(".nexus7-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir(&tmp).with_context(|| format!("writing to {}", dir.display()))?;
    Ok(tmp)
}

fn unpack(archive: &Path, into: &Path) -> Result<()> {
    let single = match suffix(archive) {
        Some(".gz") => Some("gzip"),
        Some(".xz") => Some("xz"),
        Some(".bz2") => Some("bzip2"),
        Some(".zst") => Some("zstd"),
        _ => None,
    };
    // A lone compressed file is not an archive to bsdtar.
    if let Some(tool) = single {
        let out = fs::File::create_new(into.join(stem(archive)))?;
        let mut cmd = Command::new(tool);
        cmd.arg("-dc").arg(archive).stdout(out);
        return run(cmd);
    }
    need_bsdtar()?;
    let mut cmd = Command::new("bsdtar");
    // Its default refuses absolute paths and `..` in member names.
    cmd.arg("-xf").arg(archive).arg("-C").arg(into).stdout(Stdio::null());
    run(cmd)
}

/// Unpacks into `dir`, either directly or into a new folder named after the archive.
/// Existing files are never replaced. Returns one of the new items.
pub fn extract(archive: &Path, dir: &Path, own_folder: bool) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = scratch(dir)?;
    let done = unpack(archive, &tmp).and_then(|()| {
        if own_folder {
            let to = free_name(dir, &stem(archive));
            fs::rename(&tmp, &to)?;
            return Ok(to);
        }
        let mut first = None;
        for e in fs::read_dir(&tmp)? {
            let e = e?;
            let to = free_name(dir, &e.file_name().to_string_lossy());
            fs::rename(e.path(), &to)?;
            first.get_or_insert(to);
        }
        first.context("the archive is empty")
    });
    let _ = fs::remove_dir_all(&tmp);
    done
}

/// Packs `items`, all inside `dir`, into the archive `name` there.
pub fn compress(items: &[PathBuf], dir: &Path, name: &str) -> Result<PathBuf> {
    need_bsdtar()?;
    let lower = name.to_lowercase();
    let Some(kind) = PACK.iter().find(|s| lower.len() > s.len() && lower.ends_with(*s)) else {
        bail!("End the name with {}", PACK.join(", "));
    };
    let tmp = scratch(dir)?;
    let made = tmp.join(format!("archive{kind}"));
    let mut cmd = Command::new("bsdtar");
    cmd.arg("-a").arg("-cf").arg(&made).arg("-C").arg(dir).arg("--").stdout(Stdio::null());
    for item in items {
        let file = item.file_name().context("not a file")?.to_string_lossy().into_owned();
        // bsdtar reads `@name` as "the contents of the archive name".
        cmd.arg(if file.starts_with('@') { format!("./{file}") } else { file });
    }
    let done = run(cmd).and_then(|()| {
        let to = free_name(dir, name);
        fs::rename(&made, &to)?;
        Ok(to)
    });
    let _ = fs::remove_dir_all(&tmp);
    done
}

//! File manager.
use super::{Action, App, Cx, Dialog, Launch, MenuItem, TermSpec, archive, fileinfo, terminal};
use crate::{
    backend::Waker,
    config::{self, Config, FileView, SortKey},
    icons::Icon,
    input::{Button, Key, KeyEv, MouseEv, MouseKind},
    platform,
    ui::{self, Field, Hits},
    util,
};
use anyhow::{Context, Result, bail};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::{
    cmp::Ordering,
    collections::BTreeSet,
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant, SystemTime},
};

pub fn trash_dir() -> PathBuf {
    config::user_data_home().join("Trash")
}

/// Home and the user's standard folders that exist.
pub fn places() -> Vec<(String, Icon, PathBuf)> {
    let home = config::home();
    let mut v = vec![("Home".to_string(), Icon::Home, home.clone())];
    for name in ["Desktop", "Documents", "Downloads", "Music", "Pictures", "Videos"] {
        let p = home.join(name);
        if p.is_dir() {
            v.push((name.into(), icon_for(&p), p));
        }
    }
    v.push(("Trash".into(), Icon::Trash, trash_dir().join("files")));
    v
}

fn extension(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

const IMAGES: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp"];
const AUDIO: &[&str] = &["mp3", "flac", "ogg", "opus", "wav", "m4a", "aac", "wma"];
const VIDEO: &[&str] = &["mp4", "mkv", "webm", "avi", "mov", "m4v", "mpg", "mpeg", "ogv"];
const ARCHIVES: &[&str] = &["zip", "tar", "gz", "xz", "bz2", "zst", "7z", "rar", "tgz", "deb", "iso"];
const WEB: &[&str] = &["html", "htm", "xhtml", "pdf", "svg"];
const CODE: &[&str] = &[
    "rs", "py", "c", "h", "cpp", "hpp", "js", "ts", "go", "java", "sh", "toml", "json", "yaml", "yml", "xml", "css",
    "lua", "sql", "html", "htm",
];
const TEXT: &[&str] = &["txt", "md", "log", "conf", "cfg", "ini", "csv", "rst", "tex", "service", "desktop"];

pub fn icon_for(p: &Path) -> Icon {
    if p.is_dir() {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return match name.as_str() {
            _ if p.parent() != Some(&config::home()) => Icon::Folder,
            "Desktop" => Icon::Desktop,
            "Documents" => Icon::FolderDocument,
            "Downloads" => Icon::FolderDownload,
            "Music" => Icon::FolderMusic,
            "Pictures" => Icon::FolderPicture,
            "Public" => Icon::FolderPublic,
            "Templates" => Icon::FolderTemplate,
            "Videos" => Icon::FolderVideo,
            _ => Icon::Folder,
        };
    }
    let e = extension(p);
    let has = |l: &[&str]| l.contains(&e.as_str());
    match () {
        _ if has(IMAGES) => Icon::ImageFile,
        _ if has(AUDIO) => Icon::AudioFile,
        _ if has(VIDEO) => Icon::VideoFile,
        _ if has(ARCHIVES) => Icon::Archive,
        _ if has(CODE) => Icon::CodeFile,
        _ if has(TEXT) || p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("README")) => Icon::TextFile,
        _ => Icon::File,
    }
}

fn file_url(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

fn looks_like_text(p: &Path) -> bool {
    let mut head = vec![];
    fs::File::open(p).and_then(|f| f.take(4096).read_to_end(&mut head)).is_ok()
        && !head.contains(&0)
        && match std::str::from_utf8(&head) {
            Ok(_) => true,
            // A character cut by the read limit is fine.
            Err(e) => e.error_len().is_none(),
        }
}

/// Decides which program opens a file.
pub fn opener(p: &Path, _cfg: &Config) -> Result<Action> {
    let meta = p.metadata().with_context(|| format!("opening {}", p.display()))?;
    if meta.is_dir() {
        return Ok(Action::Launch(Launch::Files(p.into())));
    }
    let e = extension(p);
    let has = |l: &[&str]| l.contains(&e.as_str());
    let path = p.to_string_lossy().into_owned();
    if has(IMAGES) {
        return Ok(Action::Launch(Launch::Picture(p.into())));
    }
    if has(WEB) {
        return Ok(Action::Browse(Some(file_url(p))));
    }
    if has(AUDIO) {
        return Ok(crate::menu::music_player(Some(p.into())));
    }
    if has(VIDEO) && util::which("mpv").is_some() {
        return Ok(Action::Gui(vec!["mpv".into(), "--force-window=yes".into(), path]));
    }
    if e == "desktop" {
        let id = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(entry) = crate::gui::entries().into_iter().find(|e| e.id == id) {
            if let super::MenuKind::Act(a) = crate::menu::entry_item(&entry).kind {
                return Ok(a);
            }
        }
    }
    if has(TEXT) || has(CODE) || meta.len() == 0 {
        return Ok(Action::Launch(Launch::Editor(Some(p.into()))));
    }
    if let Some(entry) = mime_handler(p) {
        let argv = entry.argv(Some(&path));
        return Ok(if entry.terminal {
            Action::Launch(Launch::Terminal(TermSpec { argv, title: entry.name, ..TermSpec::default() }))
        } else {
            Action::Gui(argv)
        });
    }
    if looks_like_text(p) {
        return Ok(Action::Launch(Launch::Editor(Some(p.into()))));
    }
    bail!("No program is set up to open {}", p.file_name().unwrap_or_default().to_string_lossy())
}

fn mime_handler(p: &Path) -> Option<crate::gui::DesktopEntry> {
    let run = |args: &[&std::ffi::OsStr]| {
        let out = Command::new("xdg-mime").args(args).output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!s.is_empty()).then_some(s)
    };
    let mime = run(&["query".as_ref(), "filetype".as_ref(), p.as_os_str()])?;
    if mime.starts_with("text/") {
        return None;
    }
    let default = run(&["query".as_ref(), "default".as_ref(), mime.as_ref()]);
    let entries = crate::gui::entries();
    entries
        .iter()
        .find(|e| Some(&e.id) == default.as_ref())
        .or_else(|| entries.iter().find(|e| e.mime.contains(&mime)))
        .cloned()
}

#[derive(Clone)]
struct Entry {
    name: String,
    path: PathBuf,
    dir: bool,
    size: u64,
    modified: i64,
    kind: String,
    icon: Icon,
}

fn order(a: &Entry, b: &Entry, view: FileView) -> Ordering {
    let folders = if view.folders_first { b.dir.cmp(&a.dir) } else { Ordering::Equal };
    let name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
    let by = match view.sort {
        SortKey::Name => name(),
        SortKey::Size => a.size.cmp(&b.size).then_with(name),
        SortKey::Type => a.kind.cmp(&b.kind).then_with(name),
        SortKey::Modified => a.modified.cmp(&b.modified).then_with(name),
    };
    folders.then(if view.reverse { by.reverse() } else { by })
}

struct Device {
    path: String,
    label: String,
    mount: Option<PathBuf>,
    removable: bool,
}

fn devices() -> Vec<Device> {
    let out = Command::new("lsblk").args(["-J", "-o", "PATH,LABEL,FSTYPE,MOUNTPOINT,RM,HOTPLUG,SIZE,TYPE"]).output();
    let text = out.map(|o| o.stdout).unwrap_or_default();
    let root: serde_json::Value = serde_json::from_slice(&text).unwrap_or_default();
    let mut found = vec![Device { path: String::new(), label: "Root (/)".into(), mount: Some("/".into()), removable: false }];
    let mut queue: Vec<&serde_json::Value> = root["blockdevices"].as_array().into_iter().flatten().collect();
    while let Some(d) = queue.pop() {
        queue.extend(d["children"].as_array().into_iter().flatten());
        let fs = d["fstype"].as_str().unwrap_or("");
        let mount = d["mountpoint"].as_str();
        let removable = d["rm"] == true || d["hotplug"] == true;
        let hidden = ["/", "/boot", "/boot/efi", "/efi", "[SWAP]"];
        if fs.is_empty()
            || ["swap", "crypto_LUKS", "LVM2_member", "linux_raid_member", "squashfs"].contains(&fs)
            || mount.is_some_and(|m| hidden.contains(&m) || m.starts_with("/run/live"))
            || (mount.is_none() && !removable)
        {
            continue;
        }
        let path = d["path"].as_str().unwrap_or("").to_string();
        let name = d["label"].as_str().filter(|l| !l.is_empty());
        let label = match (name, mount) {
            (Some(n), _) => n.to_string(),
            (None, Some(m)) => m.to_string(),
            (None, None) => format!("{} disk", d["size"].as_str().unwrap_or("USB")),
        };
        if found.iter().all(|f| f.path != path) {
            found.push(Device { path, label, mount: mount.map(PathBuf::from), removable });
        }
    }
    found[1..].sort_by(|a, b| a.path.cmp(&b.path));
    found
}

#[derive(Clone)]
enum Spot {
    Back,
    Forward,
    Up,
    Address,
    Search,
    Place(PathBuf),
    Device(String, Option<PathBuf>),
    Item(usize),
    ViewToggle,
    Settings,
    Column(SortKey),
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Grid,
    Address,
    Search,
}

pub struct Files {
    dir: PathBuf,
    all: Vec<Entry>,
    shown: Vec<Entry>,
    error: Option<String>,
    cursor: usize,
    marked: BTreeSet<PathBuf>,
    top: usize,
    columns: usize,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    focus: Focus,
    address: Field,
    search: Field,
    /// Copy of the configured view, refreshed before each use.
    view: FileView,
    /// Whether the entry under the cursor is highlighted; nothing is in a freshly shown folder.
    selected: bool,
    /// Entry under the pointer, for the full-name tooltip.
    hover: Option<usize>,
    info: Option<(PathBuf, fileinfo::Info)>,
    /// Items waiting for the answer to a dialog.
    pending: Vec<PathBuf>,
    /// Archive work finished in the background: a message and the new item.
    jobs: (Sender<Done>, Receiver<Done>),
    read_at: Option<SystemTime>,
    checked: Instant,
    places: Vec<(String, Icon, PathBuf)>,
    devices: Vec<Device>,
    /// Devices and mount results arrive from background threads.
    incoming: Option<Receiver<Vec<Device>>>,
    mounting: Option<Receiver<Result<Option<PathBuf>, String>>>,
    free: u64,
    hits: Hits<Spot>,
    grid: Rect,
}

type Done = Result<(String, PathBuf), String>;

/// Paths and whether they are to be moved, shared by all file windows.
static CUT_BUFFER: std::sync::Mutex<(Vec<PathBuf>, bool)> = std::sync::Mutex::new((vec![], false));

const ITEM_W: u16 = 16;
const ITEM_H: u16 = 5;
const SIDE: u16 = 20;

impl Files {
    pub fn new(dir: PathBuf) -> Files {
        if dir == trash_dir().join("files") {
            let _ = fs::create_dir_all(&dir);
        }
        let mut f = Files {
            dir: config::home(),
            all: vec![],
            shown: vec![],
            error: None,
            cursor: 0,
            marked: BTreeSet::new(),
            top: 0,
            columns: 1,
            back: vec![],
            forward: vec![],
            focus: Focus::Grid,
            address: Field::default(),
            search: Field::default(),
            view: FileView::default(),
            selected: false,
            hover: None,
            info: None,
            pending: vec![],
            jobs: mpsc::channel(),
            read_at: None,
            checked: Instant::now(),
            places: places(),
            devices: vec![],
            incoming: None,
            mounting: None,
            free: 0,
            hits: Hits::default(),
            grid: Rect::default(),
        };
        f.dir = dir.canonicalize().unwrap_or(dir);
        f.reload();
        f
    }

    fn refresh_devices(&mut self, waker: &Waker) {
        let (tx, rx) = mpsc::channel();
        let waker = waker.clone();
        std::thread::spawn(move || {
            let _ = tx.send(devices());
            crate::request_redraw(&waker);
        });
        self.incoming = Some(rx);
    }

    fn in_trash(&self) -> bool {
        self.dir == trash_dir().join("files")
    }

    fn reload(&mut self) {
        self.address = Field::new(&self.dir.to_string_lossy());
        self.read_at = self.dir.metadata().and_then(|m| m.modified()).ok();
        self.free = platform::disk_free(&self.dir).0;
        self.all.clear();
        self.error = None;
        match fs::read_dir(&self.dir) {
            Ok(rd) => {
                self.all = rd
                    .flatten()
                    .map(|e| {
                        let path = e.path();
                        let meta = path.metadata().or_else(|_| path.symlink_metadata()).ok();
                        let dir = meta.as_ref().is_some_and(|m| m.is_dir());
                        let executable = meta.as_ref().is_some_and(|m| m.permissions().mode() & 0o111 != 0);
                        Entry {
                            name: e.file_name().to_string_lossy().into_owned(),
                            dir,
                            size: meta.as_ref().filter(|m| m.is_file()).map_or(0, |m| m.len()),
                            modified: meta.as_ref().map_or(0, |m| m.mtime()),
                            kind: fileinfo::kind(&path, dir, executable),
                            icon: icon_for(&path),
                            path,
                        }
                    })
                    .collect();
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.info = None;
        self.filter();
    }

    fn filter(&mut self) {
        let q = self.search.value().to_lowercase();
        let view = self.view;
        self.all.sort_by(|a, b| order(a, b, view));
        let keep = |e: &&Entry| (view.hidden || !e.name.starts_with('.')) && (q.is_empty() || e.name.to_lowercase().contains(&q));
        self.shown = self.all.iter().filter(keep).cloned().collect();
        self.hover = None;
        self.cursor = self.cursor.min(self.shown.len().saturating_sub(1));
        self.marked.retain(|p| self.shown.iter().any(|e| e.path == *p));
    }

    fn visit(&mut self, to: PathBuf) {
        self.dir = to;
        self.cursor = 0;
        self.top = 0;
        self.marked.clear();
        self.selected = false;
        self.search = Field::default();
        self.focus = Focus::Grid;
        self.reload();
    }

    fn go(&mut self, to: PathBuf) {
        if to != self.dir {
            self.back.push(self.dir.clone());
            self.forward.clear();
        }
        self.visit(to);
    }

    fn step_history(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.back, &mut self.forward) } else { (&mut self.forward, &mut self.back) };
        if let Some(p) = from.pop() {
            to.push(self.dir.clone());
            self.visit(p);
        }
    }

    fn up(&mut self) {
        let Some(parent) = self.dir.parent().map(Path::to_path_buf) else { return };
        let from = self.dir.clone();
        self.go(parent);
        self.highlight(&from);
    }

    /// Moves the cursor to `p` if it is listed.
    fn select(&mut self, p: &Path) -> bool {
        let found = self.shown.iter().position(|e| e.path == p);
        self.cursor = found.unwrap_or(self.cursor);
        found.is_some()
    }

    fn highlight(&mut self, p: &Path) {
        self.selected = self.select(p) || self.selected;
    }

    /// The highlighted entry under the cursor.
    fn current(&self) -> Option<&Entry> {
        self.shown.get(self.cursor).filter(|_| self.selected)
    }

    /// Filters and sorts again, keeping the cursor on the same entry.
    fn refilter(&mut self) {
        let at = self.shown.get(self.cursor).map(|e| e.path.clone());
        self.filter();
        if let Some(p) = at {
            self.select(&p);
        }
        self.follow();
    }

    fn sync_view(&mut self, cfg: &Config) {
        if self.view != cfg.files {
            self.view = cfg.files;
            self.top = 0;
            if !self.view.details {
                self.columns = (self.grid.width / ITEM_W).max(1) as usize;
            } else {
                self.columns = 1;
            }
            self.refilter();
        }
    }

    fn set_view(&mut self, view: FileView, cx: &mut Cx) {
        let cfg = Config { files: view, ..cx.cfg.clone() };
        self.sync_view(&cfg);
        cx.send(Action::SetConfig(Box::new(cfg)));
    }

    /// Sorting by the current key again reverses the order.
    fn sort_by(&mut self, key: SortKey, cx: &mut Cx) {
        let reverse = self.view.sort == key && !self.view.reverse;
        self.set_view(FileView { sort: key, reverse, ..self.view }, cx);
    }

    fn open(&mut self, i: usize, cx: &mut Cx) {
        let Some(e) = self.shown.get(i).cloned() else { return };
        if self.in_trash() {
            return cx.notify("Restore the item to open it");
        }
        if e.dir { self.go(e.path) } else { cx.send(Action::OpenPath(e.path)) }
    }

    /// Marked entries, or the highlighted one.
    fn chosen(&self) -> Vec<PathBuf> {
        if self.marked.is_empty() {
            self.current().map(|e| e.path.clone()).into_iter().collect()
        } else {
            self.marked.iter().cloned().collect()
        }
    }

    fn finish(&mut self, r: Result<()>, cx: &mut Cx) {
        self.reload();
        if let Err(e) = r {
            cx.notify(format!("{e:#}"));
        }
    }

    fn hold(&mut self, cut: bool, cx: &mut Cx) {
        let paths = self.chosen();
        if !paths.is_empty() {
            cx.notify(format!("{} {} ready to paste", paths.len(), if paths.len() == 1 { "item" } else { "items" }));
            *CUT_BUFFER.lock().unwrap() = (paths, cut);
        }
    }

    fn paste_files(&mut self, cx: &mut Cx) {
        let (paths, cut) = CUT_BUFFER.lock().unwrap().clone();
        if paths.is_empty() {
            return cx.notify("Nothing to paste");
        }
        let mut result = Ok(());
        for p in &paths {
            let r = if cut { move_into(p, &self.dir) } else { copy_into(p, &self.dir) };
            match r {
                Ok(new) => {
                    self.reload();
                    self.highlight(&new);
                }
                Err(e) => result = Err(e),
            }
        }
        if cut {
            CUT_BUFFER.lock().unwrap().0.clear();
        }
        self.finish(result, cx);
    }

    fn delete(&mut self, cx: &mut Cx) {
        let n = self.chosen().len();
        if n == 0 {
            return;
        }
        let what = if n == 1 { "this item".to_string() } else { format!("these {n} items") };
        if self.in_trash() {
            cx.send(Dialog::confirm(
                "Delete",
                &format!("Delete {what} for good?"),
                "Delete",
                Action::App("destroy".into(), String::new()),
            ));
        } else {
            self.command("trash", "", cx);
        }
    }

    /// Mounted removable devices, as shown in the side bar.
    fn mounted(&self) -> Vec<String> {
        let device = |s: &Spot| match s {
            Spot::Device(d, Some(_)) if !d.is_empty() => Some(d.clone()),
            _ => None,
        };
        self.hits.items().iter().filter_map(|(_, s)| device(s)).collect()
    }

    fn popup(&self, x: u16, y: u16, on_item: bool, cx: &mut Cx) {
        let mut items = vec![];
        if self.in_trash() {
            if on_item {
                items.push(MenuItem::cmd("Restore", Icon::ArrowLeft, "restore"));
                items.push(MenuItem::cmd("Delete for Good", Icon::Trash, "delete"));
            }
            items.push(MenuItem::cmd("Empty Trash", Icon::TrashFull, "empty"));
            return cx.send(Action::Popup { x, y, items });
        }
        if on_item {
            let e = &self.shown[self.cursor];
            items.push(MenuItem::cmd("Open", Icon::Run, "open"));
            let chosen = self.chosen();
            if chosen.iter().all(|p| p.is_file() && archive::is_archive(p)) {
                let into = match chosen.as_slice() {
                    [one] => format!("Extract to “{}/”", ui::clip(&archive::stem(one), 24)),
                    _ => "Extract Each to a Folder".into(),
                };
                items.extend([
                    MenuItem::cmd("Extract Here", Icon::Archive, "extract-here"),
                    MenuItem::cmd(&into, Icon::Folder, "extract-folder"),
                    MenuItem::cmd("Extract To…", Icon::Folder, "ask-extract"),
                ]);
            }
            if !e.dir {
                items.push(MenuItem::act("Edit as Text", Icon::Edit, Action::Launch(Launch::Editor(Some(e.path.clone())))));
            }
            if IMAGES.contains(&extension(&e.path).as_str()) {
                items.push(MenuItem::cmd("Use as Wallpaper", Icon::Picture, "wallpaper"));
            }
            items.extend([
                MenuItem::separator(),
                MenuItem::cmd("Cut", Icon::Tools, "cut"),
                MenuItem::cmd("Copy", Icon::File, "copy"),
            ]);
        }
        items.push(MenuItem::cmd("Paste", Icon::Edit, "paste"));
        if on_item {
            items.extend([
                MenuItem::separator(),
                MenuItem::cmd("Rename…", Icon::Edit, "ask-rename"),
                MenuItem::cmd("Compress…", Icon::Archive, "ask-compress"),
                MenuItem::cmd("Move to Trash", Icon::Trash, "trash"),
            ]);
        }
        let (view, view_icon) = if self.view.details {
            ("Tiles View", Icon::ViewTiles)
        } else {
            ("Details View", Icon::ViewList)
        };
        items.extend([
            MenuItem::separator(),
            MenuItem::cmd("New Folder…", Icon::Folder, "ask-folder"),
            MenuItem::cmd("New File…", Icon::TextFile, "ask-file"),
            MenuItem::act("Terminal Here", Icon::Terminal, terminal::shell_in(self.dir.clone())),
            MenuItem::separator(),
            MenuItem::cmd(view, view_icon, "view-toggle"),
            MenuItem::cmd("Show Hidden Files", check(self.view.hidden), "hidden"),
        ]);
        if !on_item {
            items.push(MenuItem::sub("Sort and View", Icon::Gear, self.view_items()));
            for d in self.mounted() {
                let name = d.rsplit('/').next().unwrap_or(&d);
                items.push(MenuItem::act(&format!("Unmount {name}"), Icon::Exit, Action::App("eject".into(), d.clone())));
            }
        }
        cx.send(Action::Popup { x, y, items });
    }

    fn view_items(&self) -> Vec<MenuItem> {
        let v = self.view;
        let sort = |label, key, cmd| MenuItem::cmd(label, check(v.sort == key), cmd);
        vec![
            MenuItem::cmd("Tiles View", check(!v.details), "view-tiles"),
            MenuItem::cmd("Details View", check(v.details), "view-details"),
            MenuItem::separator(),
            MenuItem::cmd("Show Hidden Files", check(v.hidden), "hidden"),
            MenuItem::cmd("Folders First", check(v.folders_first), "folders-first"),
            MenuItem::separator(),
            sort("Sort by Name", SortKey::Name, "sort-name"),
            sort("Sort by Size", SortKey::Size, "sort-size"),
            sort("Sort by Type", SortKey::Type, "sort-type"),
            sort("Sort by Date Modified", SortKey::Modified, "sort-modified"),
            MenuItem::cmd("Reverse Order", check(v.reverse), "reverse"),
        ]
    }

    /// Everything that can be set about file windows, behind the gear button.
    fn settings_popup(&self, x: u16, y: u16, cx: &mut Cx) {
        let items = self.view_items();
        cx.send(Action::Popup { x, y, items });
    }

    fn extract(&mut self, dir: PathBuf, own_folder: bool, items: Vec<PathBuf>, cx: &mut Cx) {
        if items.is_empty() {
            return;
        }
        cx.notify("Extracting…");
        let (tx, waker) = (self.jobs.0.clone(), cx.waker.clone());
        std::thread::spawn(move || {
            for a in items {
                let name = a.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let done = archive::extract(&a, &dir, own_folder)
                    .map(|new| (format!("Extracted {name} to {}", util::tilde(&dir)), new))
                    .map_err(|e| format!("Could not extract {name}: {e:#}"));
                let _ = tx.send(done);
                crate::request_redraw(&waker);
            }
        });
    }

    fn compress(&mut self, name: &str, cx: &mut Cx) {
        let items = std::mem::take(&mut self.pending);
        let Some(dir) = items.first().and_then(|p| p.parent()).map(Path::to_path_buf) else { return };
        let name = match valid_name(name) {
            Ok(n) => n.to_string(),
            Err(e) => return cx.notify(format!("{e:#}")),
        };
        cx.notify("Compressing…");
        let (tx, waker) = (self.jobs.0.clone(), cx.waker.clone());
        std::thread::spawn(move || {
            let done = archive::compress(&items, &dir, &name)
                .map(|new| (format!("Created {}", new.file_name().unwrap_or_default().to_string_lossy()), new))
                .map_err(|e| format!("Could not create {name}: {e:#}"));
            let _ = tx.send(done);
            crate::request_redraw(&waker);
        });
    }

    fn device(&mut self, dev: String, mount: Option<PathBuf>, cx: &mut Cx) {
        if let Some(m) = mount {
            return self.go(m);
        }
        let (tx, rx) = mpsc::channel();
        let waker = cx.waker.clone();
        std::thread::spawn(move || {
            let r = platform::detect().mount(&dev).map(|p| Some(p.into())).map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            crate::request_redraw(&waker);
        });
        self.mounting = Some(rx);
    }

    fn eject(&mut self, dev: String, cx: &mut Cx) {
        let (tx, rx) = mpsc::channel();
        let waker = cx.waker.clone();
        std::thread::spawn(move || {
            let r = platform::detect().unmount(&dev).map(|_| None).map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            crate::request_redraw(&waker);
        });
        self.mounting = Some(rx);
    }

    /// Screen rows taken by one row of entries.
    fn row_height(&self) -> u16 {
        if self.view.details { 1 } else { ITEM_H }
    }

    fn visible_rows(&self) -> usize {
        // The details view spends its first line on the column headers.
        let height = self.grid.height.saturating_sub(self.view.details as u16);
        (height / self.row_height()).max(1) as usize
    }

    fn follow(&mut self) {
        let rows = self.visible_rows();
        ui::scroll_to(&mut self.top, self.cursor / self.columns, rows);
    }

    fn draw_sidebar(&mut self, area: Rect, buf: &mut Buffer, cx: &Cx) {
        let t = cx.theme;
        let mut y = area.y;
        for (name, icon, path) in &self.places {
            if y >= area.bottom() {
                return;
            }
            let row = Rect::new(area.x, y, area.width, 1);
            let on = *path == self.dir;
            let style = if on { t.selected() } else { t.base() };
            ui::fill(buf, row, style);
            ui::icon(buf, row.x + 1, y, *icon, if on { style } else { t.border() });
            ui::text(buf, row.x + 4, y, name, row.width - 4, style);
            self.hits.add(row, Spot::Place(path.clone()));
            y += 1;
        }
        if y + 2 >= area.bottom() {
            return;
        }
        ui::hline(buf, area.x, y, area.width, t.border());
        ui::text(buf, area.x + 1, y + 1, "Devices", area.width - 1, t.base());
        y += 2;
        for d in &self.devices {
            if y >= area.bottom() {
                break;
            }
            let on = d.mount.as_ref() == Some(&self.dir);
            let style = match (on, &d.mount) {
                (true, _) => t.selected(),
                (_, None) => t.dimmed(),
                _ => t.base(),
            };
            let row = Rect::new(area.x, y, area.width, 1);
            ui::fill(buf, row, style);
            ui::icon(buf, row.x + 1, y, if d.removable { Icon::Usb } else { Icon::Disk }, if on { style } else { t.border() });
            ui::text(buf, row.x + 4, y, &ui::clip(&d.label, row.width as usize - 5), row.width - 4, style);
            self.hits.add(row, Spot::Device(d.path.clone(), d.mount.clone()));
            y += 1;
        }
    }

    fn draw_grid(&mut self, area: Rect, buf: &mut Buffer, cx: &Cx) {
        self.grid = area;
        self.columns = if self.view.details { 1 } else { (area.width / ITEM_W).max(1) as usize };
        let rows = self.visible_rows();
        let total = self.shown.len().div_ceil(self.columns);
        self.top = self.top.min(total.saturating_sub(rows));
        let tooltip = if self.view.details { self.draw_details(area, buf, cx) } else { self.draw_tiles(area, buf, cx) };
        if self.shown.is_empty() {
            let msg = match &self.error {
                Some(e) => e.as_str(),
                None if !self.search.is_empty() => "Nothing found",
                None => "This folder is empty",
            };
            return ui::centered(buf, area, area.y + area.height / 3, msg, cx.theme.dimmed());
        }
        if total > rows {
            let head = self.view.details as u16;
            let h = self.row_height() as usize;
            ui::scrollbar(buf, area.right() - 1, area.y + head, area.height - head, self.top * h, total * h, cx.theme);
        }
        if let Some((name, at)) = tooltip {
            draw_tooltip(buf, area, at, &name, cx);
        }
    }

    fn style_of(&self, i: usize, cx: &Cx) -> Style {
        let marked = self.marked.contains(&self.shown[i].path);
        let here = i == self.cursor && self.selected && self.focus == Focus::Grid;
        if marked || (here && cx.focused) { cx.theme.soft_selected() } else { cx.theme.base() }
    }

    /// Returns the hovered name, and where it is drawn, if it was cut short.
    fn draw_tiles(&mut self, area: Rect, buf: &mut Buffer, cx: &Cx) -> Option<(String, Rect)> {
        let pitch = area.width / self.columns as u16;
        let mut tooltip = None;
        let rows = self.visible_rows();
        for (i, e) in self.shown.iter().enumerate().skip(self.top * self.columns).take(rows * self.columns) {
            let (col, row) = (i % self.columns, i / self.columns - self.top);
            let r = Rect::new(area.x + col as u16 * pitch, area.y + row as u16 * ITEM_H, pitch - 1, ITEM_H - 1);
            let style = self.style_of(i, cx);
            let icon_x = r.x + (r.width - 6) / 2;
            crate::tiles::draw_icon(buf, Rect::new(icon_x, r.y, 6, 3), e.icon, cx.theme.border());
            let name = ui::clip(&e.name, r.width as usize);
            let w = name.chars().count() as u16;
            ui::text(buf, r.x + (r.width - w) / 2, r.y + 3, &name, r.width, style);
            if self.hover == Some(i) && name != e.name {
                tooltip = Some((e.name.clone(), Rect::new(r.x, r.y + 3, r.width, 1)));
            }
            self.hits.add(r, Spot::Item(i));
        }
        tooltip
    }

    fn draw_details(&mut self, area: Rect, buf: &mut Buffer, cx: &Cx) -> Option<(String, Rect)> {
        let t = cx.theme;
        // Narrow windows drop the type first, then the date. The last column is the scrollbar.
        let width = area.width.saturating_sub(1);
        let size_w = 10;
        let date_w = if width >= 40 { 17 } else { 0 };
        let kind_w = if width >= 60 { 14 } else { 0 };
        let name_w = width.saturating_sub(size_w + kind_w + date_w);
        let columns = [
            ("Name", SortKey::Name, name_w),
            ("Size", SortKey::Size, size_w),
            ("Type", SortKey::Type, kind_w),
            ("Modified", SortKey::Modified, date_w),
        ];
        let head = Rect::new(area.x, area.y, area.width, 1);
        ui::fill(buf, head, t.title());
        let mut x = area.x;
        for (label, key, w) in columns.into_iter().filter(|c| c.2 > 0) {
            let mark = match (self.view.sort == key, self.view.reverse) {
                (false, _) => "",
                (true, false) => " ▲",
                (true, true) => " ▼",
            };
            let label = format!("{label}{mark}");
            match key {
                SortKey::Size => {
                    let start = x + w.saturating_sub(label.chars().count() as u16 + 1);
                    ui::text(buf, start, area.y, &label, w, t.title());
                }
                _ => {
                    ui::text(buf, x + 1, area.y, &label, w - 1, t.title());
                }
            }
            self.hits.add(Rect::new(x, area.y, w, 1), Spot::Column(key));
            x += w;
        }
        let mut tooltip = None;
        for (i, e) in self.shown.iter().enumerate().skip(self.top).take(self.visible_rows()) {
            let y = area.y + 1 + (i - self.top) as u16;
            if y >= area.bottom() {
                break;
            }
            let row = Rect::new(area.x, y, width, 1);
            let style = self.style_of(i, cx);
            ui::fill(buf, row, style);
            ui::icon(buf, area.x + 1, y, e.icon, if style == t.base() { t.border() } else { style });
            let room = name_w.saturating_sub(5) as usize;
            let name = ui::clip(&e.name, room);
            ui::text(buf, area.x + 4, y, &name, room as u16, style);
            if self.hover == Some(i) && name != e.name {
                tooltip = Some((e.name.clone(), Rect::new(area.x + 4, y, room as u16, 1)));
            }
            let size = if e.dir { "—".into() } else { util::human(e.size) };
            let mut x = area.x + name_w;
            ui::text(buf, x + size_w.saturating_sub(size.chars().count() as u16 + 1), y, &size, size_w, style);
            x += size_w;
            if kind_w > 0 {
                ui::text(buf, x + 1, y, &ui::clip(&e.kind, kind_w as usize - 2), kind_w - 1, style);
                x += kind_w;
            }
            if date_w > 0 {
                ui::text(buf, x + 1, y, &fileinfo::date(e.modified), date_w - 1, style);
            }
            self.hits.add(row, Spot::Item(i));
        }
        tooltip
    }

    /// Two lines describing the selection, or the folder when nothing is selected.
    fn draw_status(&mut self, area: Rect, y: u16, buf: &mut Buffer, cx: &Cx) {
        let t = cx.theme;
        let chosen = self.chosen();
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let (first, second) = match chosen.as_slice() {
            [one] if self.shown.iter().any(|e| e.path == *one) => {
                if self.info.as_ref().is_none_or(|(p, _)| p != one) {
                    self.info = Some((one.clone(), fileinfo::Info::read(one)));
                }
                let (Some(e), Some((_, info))) = (self.shown.iter().find(|e| e.path == *one), &self.info) else {
                    return;
                };
                let link = info.link.as_ref().map(|l| format!(" → {l}")).unwrap_or_default();
                let size = match info.items {
                    _ if !e.dir => util::human(e.size),
                    Some(n) => format!("{n} item{}", plural(n)),
                    None => "no access".into(),
                };
                let facts = [e.kind.clone(), size, fileinfo::date(e.modified), info.permissions.clone(), info.owner.clone()];
                (format!("{}{link}", e.name), facts.join(" · "))
            }
            _ => {
                let picked = !chosen.is_empty();
                let listed = self.shown.iter().filter(|e| !picked || self.marked.contains(&e.path));
                let (mut folders, mut files, mut size) = (0, 0, 0);
                for e in listed {
                    if e.dir {
                        folders += 1;
                    } else {
                        files += 1;
                        size += e.size;
                    }
                }
                let n = folders + files;
                let what = if picked { " selected" } else { "" };
                (
                    format!("{n} item{}{what}", plural(n)),
                    format!(
                        "{folders} folder{}, {files} file{} ({})",
                        plural(folders),
                        plural(files),
                        util::human(size)
                    ),
                )
            }
        };
        let free = format!("Free space: {}", util::human(self.free));
        let w = area.width.saturating_sub(2);
        let room = if area.width > 50 { w.saturating_sub(free.len() as u16 + 2) } else { w };
        ui::text(buf, area.x + 1, y, &ui::clip(&first, room as usize), room, t.base());
        if area.width > 50 {
            ui::text(buf, area.right() - free.len() as u16 - 1, y, &free, 30, t.base());
        }
        ui::text(buf, area.x + 1, y + 1, &ui::clip(&second, w as usize), w, t.base());
    }
}

fn check(on: bool) -> Icon {
    if on { Icon::CheckOn } else { Icon::CheckOff }
}

/// Shows a whole name in a box next to where it is cut short.
fn draw_tooltip(buf: &mut Buffer, within: Rect, at: Rect, name: &str, cx: &Cx) {
    let chars: Vec<char> = name.chars().collect();
    let width = (chars.len() as u16).min(within.width.saturating_sub(2)).max(1);
    let lines: Vec<String> = chars.chunks(width as usize).map(|c| c.iter().collect()).collect();
    let height = (lines.len() as u16 + 2).min(within.height);
    let x = at.x.min(within.right().saturating_sub(width + 2)).max(within.x);
    let below = at.bottom();
    let y = if below + height <= within.bottom() { below } else { at.y.saturating_sub(height).max(within.y) };
    let r = Rect::new(x, y, width + 2, height);
    ui::panel(buf, r, cx.theme.border(), cx.theme.base());
    for (i, line) in lines.iter().take(height.saturating_sub(2) as usize).enumerate() {
        ui::text(buf, r.x + 1, r.y + 1 + i as u16, line, width, cx.theme.base());
    }
}

/// `name`, or `name (2)`, ... when taken.
pub(super) fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if first.symlink_metadata().is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.').filter(|i| *i > 0) {
        Some(i) => name.split_at(i),
        None => (name, ""),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| p.symlink_metadata().is_err()).unwrap_or(first)
}

fn name_of(p: &Path) -> Result<String> {
    Ok(p.file_name().context("not a file")?.to_string_lossy().into_owned())
}

fn check_nesting(from: &Path, dir: &Path) -> Result<()> {
    if from.is_dir() && dir.starts_with(from) {
        bail!("A folder cannot be placed inside itself");
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let meta = from.symlink_metadata().with_context(|| format!("reading {}", from.display()))?;
    if meta.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
    } else if meta.is_dir() {
        fs::create_dir(to).with_context(|| format!("creating {}", to.display()))?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        fs::set_permissions(to, meta.permissions())?;
    } else if meta.is_file() {
        fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    } else {
        bail!("{} is not a regular file", from.display());
    }
    Ok(())
}

fn copy_into(from: &Path, dir: &Path) -> Result<PathBuf> {
    check_nesting(from, dir)?;
    let to = free_name(dir, &name_of(from)?);
    copy_tree(from, &to)?;
    Ok(to)
}

fn move_into(from: &Path, dir: &Path) -> Result<PathBuf> {
    check_nesting(from, dir)?;
    if from.parent() == Some(dir) {
        return Ok(from.into());
    }
    let to = free_name(dir, &name_of(from)?);
    move_to(from, &to)?;
    Ok(to)
}

fn move_to(from: &Path, to: &Path) -> Result<()> {
    match fs::rename(from, to) {
        // Another filesystem: copy, then remove the original only if that worked.
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            copy_tree(from, to)?;
            remove(from)
        }
        r => r.with_context(|| format!("moving {}", from.display())),
    }
}

fn remove(p: &Path) -> Result<()> {
    let dir = p.symlink_metadata().with_context(|| format!("reading {}", p.display()))?.is_dir();
    if dir { fs::remove_dir_all(p) } else { fs::remove_file(p) }.with_context(|| format!("deleting {}", p.display()))
}

fn percent_decode(s: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    std::ffi::OsString::from_vec(out).into()
}

/// Moves a file to the freedesktop.org trash at `trash`.
fn trash_into(p: &Path, trash: &Path) -> Result<()> {
    let (files, info) = (trash.join("files"), trash.join("info"));
    fs::create_dir_all(&files)?;
    fs::create_dir_all(&info)?;
    check_nesting(p, trash)?;
    let to = free_name(&files, &name_of(p)?);
    let record = info.join(format!("{}.trashinfo", name_of(&to)?));
    let t = util::local_time(util::now());
    let when = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    );
    let origin = file_url(p);
    fs::write(&record, format!("[Trash Info]\nPath={}\nDeletionDate={when}\n", &origin["file://".len()..]))?;
    move_to(p, &to).inspect_err(|_| {
        let _ = fs::remove_file(&record);
    })
}

fn restore_from(p: &Path, trash: &Path) -> Result<PathBuf> {
    let record = trash.join("info").join(format!("{}.trashinfo", name_of(p)?));
    let text = fs::read_to_string(&record).context("this item has no record of where it came from")?;
    let origin = percent_decode(text.lines().find_map(|l| l.strip_prefix("Path=")).context("damaged trash record")?);
    let dir = origin.parent().context("damaged trash record")?;
    fs::create_dir_all(dir)?;
    let to = free_name(dir, &name_of(&origin)?);
    move_to(p, &to)?;
    let _ = fs::remove_file(record);
    Ok(to)
}

fn destroy(p: &Path, trash: &Path) -> Result<()> {
    remove(p)?;
    let _ = fs::remove_file(trash.join("info").join(format!("{}.trashinfo", name_of(p)?)));
    Ok(())
}

fn valid_name(s: &str) -> Result<&str> {
    let s = s.trim();
    if s.is_empty() || s == "." || s == ".." || s.contains('/') {
        bail!("That name cannot be used");
    }
    Ok(s)
}

impl App for Files {
    fn title(&self) -> String {
        if self.in_trash() { "Trash".into() } else { self.dir.to_string_lossy().into_owned() }
    }
    fn name(&self) -> String {
        "Files".into()
    }
    fn icon(&self) -> Icon {
        Icon::Folder
    }
    fn size(&self) -> (u16, u16) {
        (90, 28)
    }
    fn min_size(&self) -> (u16, u16) {
        (52, 14)
    }

    fn pointer_left(&mut self) {
        self.hover = None;
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        self.sync_view(cx.cfg);
        let t = cx.theme;
        self.hits.clear();
        // Toolbar.
        let y = area.y;
        let mut x = area.x + 1;
        for (icon, spot, on) in [
            (Icon::ArrowLeft, Spot::Back, !self.back.is_empty()),
            (Icon::ArrowRight, Spot::Forward, !self.forward.is_empty()),
            (Icon::ArrowUp, Spot::Up, self.dir.parent().is_some()),
        ] {
            ui::icon(buf, x, y, icon, if on { t.border() } else { t.dimmed() });
            self.hits.add(Rect::new(x - 1, y, 4, 1), spot);
            ui::vline(buf, x + 3, y, 1, t.dimmed());
            x += 5;
        }
        let right = area.right() - 12;
        let editing = self.focus == Focus::Search || !self.search.is_empty();
        let w = right - x;
        if editing {
            ui::text(buf, x, y, "Find: ", 6, t.label());
            self.search.draw(buf, x + 6, y, w - 6, self.focus == Focus::Search && cx.focused, t);
        } else {
            self.address.draw(buf, x, y, w, self.focus == Focus::Address && cx.focused, t);
        }
        self.hits.add(Rect::new(x, y, w, 1), if editing { Spot::Search } else { Spot::Address });
        // The view button shows what it switches to.
        let view = if self.view.details { Icon::ViewTiles } else { Icon::ViewList };
        for (x, icon, spot) in [
            (right, Icon::Search, Spot::Search),
            (right + 4, view, Spot::ViewToggle),
            (right + 8, Icon::Gear, Spot::Settings),
        ] {
            ui::vline(buf, x, y, 1, t.border());
            ui::icon(buf, x + 1, y, icon, t.border());
            self.hits.add(Rect::new(x, y, 4, 1), spot);
        }
        ui::hline(buf, area.x, y + 1, area.width, t.border());

        // Status lines.
        let status = area.bottom() - 2;
        ui::hline(buf, area.x, status - 1, area.width, t.border());
        self.draw_status(area, status, buf, cx);

        let body = Rect::new(area.x, y + 2, area.width, area.height.saturating_sub(5));
        let side = Rect { width: SIDE, ..body };
        self.draw_sidebar(side, buf, cx);
        ui::vline(buf, side.right(), body.y, body.height, t.border());
        for (y, c) in [(body.y - 1, "┬"), (body.bottom(), "┴")] {
            ui::text(buf, side.right(), y, c, 1, t.border());
        }
        let grid = Rect::new(side.right() + 2, body.y, body.width - SIDE - 2, body.height);
        self.draw_grid(grid, buf, cx);
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        self.sync_view(cx.cfg);
        self.hover = None;
        match self.focus {
            Focus::Address => {
                match k.key {
                    Key::Esc => {
                        self.address = Field::new(&self.dir.to_string_lossy());
                        self.focus = Focus::Grid;
                    }
                    Key::Enter => {
                        let p = util::expand(&self.address.value());
                        let p = if p.is_absolute() { p } else { self.dir.join(p) };
                        if p.is_dir() {
                            self.go(p.canonicalize().unwrap_or(p));
                        } else if p.exists() {
                            self.focus = Focus::Grid;
                            cx.send(Action::OpenPath(p));
                        } else {
                            cx.notify("No such file or folder");
                        }
                    }
                    _ => {
                        self.address.key(k);
                    }
                }
                return;
            }
            Focus::Search => {
                match k.key {
                    Key::Esc => {
                        self.search = Field::default();
                        self.focus = Focus::Grid;
                        self.filter();
                    }
                    Key::Enter | Key::Down => self.focus = Focus::Grid,
                    _ => {
                        if self.search.key(k) {
                            self.filter();
                        }
                    }
                }
                return;
            }
            Focus::Grid => {}
        }
        let (n, cols, page) = (self.shown.len(), self.columns as isize, (self.visible_rows() * self.columns) as isize);
        let mv = match k.key {
            Key::Left if k.mods.alt => return self.step_history(true),
            Key::Right if k.mods.alt => return self.step_history(false),
            Key::Up if k.mods.alt => return self.up(),
            Key::Backspace => return self.up(),
            Key::Left => Some(-1),
            Key::Right => Some(1),
            Key::Up => Some(-cols),
            Key::Down => Some(cols),
            Key::PageUp => Some(-page),
            Key::PageDown => Some(page),
            Key::Home => Some(-(n as isize)),
            Key::End => Some(n as isize),
            _ => None,
        };
        if let Some(d) = mv {
            // The first arrow press only shows where the cursor is.
            let shows = !self.selected && !matches!(k.key, Key::Home | Key::End);
            ui::step(&mut self.cursor, if shows { 0 } else { d }, n);
            self.selected = n > 0;
            self.marked.clear();
            self.follow();
            return;
        }
        match k.key {
            Key::Enter if self.selected => self.open(self.cursor, cx),
            Key::Enter => self.selected = !self.shown.is_empty(),
            Key::Esc if !self.search.is_empty() => {
                self.search = Field::default();
                self.filter();
            }
            Key::Esc => {
                self.marked.clear();
                self.selected = false;
            }
            Key::Delete => self.delete(cx),
            Key::F(2) => self.command("ask-rename", "", cx),
            Key::F(5) => self.reload(),
            Key::Char(' ') => {
                if let Some(e) = self.shown.get(self.cursor) {
                    if !self.marked.remove(&e.path) {
                        self.marked.insert(e.path.clone());
                    }
                    self.selected = true;
                    ui::step(&mut self.cursor, 1, n);
                }
            }
            _ if k.ctrl('l') => {
                self.focus = Focus::Address;
                self.address.all_selected = true;
            }
            _ if k.ctrl('f') => self.focus = Focus::Search,
            _ if k.ctrl('h') => self.command("hidden", "", cx),
            _ if k.ctrl('c') => self.hold(false, cx),
            _ if k.ctrl('x') => self.hold(true, cx),
            _ if k.ctrl('v') => self.paste_files(cx),
            _ if k.ctrl('a') => self.marked = self.shown.iter().map(|e| e.path.clone()).collect(),
            _ if k.ctrl('n') => self.command("ask-folder", "", cx),
            // Typing jumps to a matching name.
            _ => {
                if let Some(c) = k.text() {
                    let c = c.to_lowercase().to_string();
                    let order = (1..=n).map(|d| (self.cursor + d) % n);
                    if let Some(i) = order.into_iter().find(|i| self.shown[*i].name.to_lowercase().starts_with(&c)) {
                        self.cursor = i;
                        self.selected = true;
                        self.follow();
                    }
                }
            }
        }
    }

    fn context_menu(&mut self, area: Rect, cx: &mut Cx) {
        if self.focus != Focus::Grid {
            return;
        }
        if !self.selected || self.cursor >= self.shown.len() {
            return self.popup(area.x + area.width / 3, area.y + 4, false, cx);
        }
        if !self.marked.contains(&self.shown[self.cursor].path) {
            self.marked.clear();
        }
        let at = self.hits.find(|s| matches!(s, Spot::Item(i) if *i == self.cursor));
        let (x, y) = at.map_or((area.x + 2, area.y + 2), |r| (r.x + 2, r.y + 1));
        self.popup(x, y, true, cx);
    }

    fn mouse(&mut self, m: &MouseEv, _area: Rect, cx: &mut Cx) {
        let spot = self.hits.at(m.x, m.y);
        self.hover = match (m.kind, &spot) {
            (MouseKind::Move, Some(Spot::Item(i))) => Some(*i),
            _ => None,
        };
        match m.kind {
            MouseKind::Wheel(n) => {
                let n = if self.view.details { n * 3 } else { n };
                let total = self.shown.len().div_ceil(self.columns);
                self.top = self.top.saturating_add_signed(n as isize).min(total.saturating_sub(self.visible_rows()));
            }
            MouseKind::Down(Button::Left) => match spot {
                Some(Spot::Back) => self.step_history(true),
                Some(Spot::Forward) => self.step_history(false),
                Some(Spot::Up) => self.up(),
                Some(Spot::Address) => {
                    self.focus = Focus::Address;
                    self.address.all_selected = true;
                }
                Some(Spot::Search) => self.focus = Focus::Search,
                Some(Spot::Place(p)) => {
                    let _ = (p == trash_dir().join("files")).then(|| fs::create_dir_all(&p));
                    self.go(p);
                }
                Some(Spot::Device(d, mount)) => self.device(d, mount, cx),
                Some(Spot::ViewToggle) => self.command("view-toggle", "", cx),
                Some(Spot::Settings) => self.settings_popup(m.x, m.y, cx),
                Some(Spot::Column(key)) => self.sort_by(key, cx),
                Some(Spot::Item(i)) => {
                    self.focus = Focus::Grid;
                    // Ctrl-click extends the highlighted entry into a selection.
                    if m.mods.ctrl && self.marked.is_empty() && i != self.cursor {
                        self.marked.extend(self.current().map(|e| e.path.clone()));
                    }
                    self.cursor = i;
                    self.selected = true;
                    if m.double {
                        return self.open(i, cx);
                    }
                    let p = self.shown[i].path.clone();
                    if m.mods.ctrl {
                        if !self.marked.remove(&p) {
                            self.marked.insert(p);
                        } else if self.marked.is_empty() {
                            self.selected = false;
                        }
                    } else {
                        self.marked.clear();
                    }
                }
                None => {
                    self.focus = Focus::Grid;
                    self.marked.clear();
                    self.selected = false;
                }
            },
            MouseKind::Down(Button::Right) => match spot {
                Some(Spot::Item(i)) => {
                    if !self.marked.contains(&self.shown[i].path) {
                        self.marked.clear();
                    }
                    self.cursor = i;
                    self.selected = true;
                    self.popup(m.x, m.y, true, cx);
                }
                Some(Spot::Device(d, Some(_))) if !d.is_empty() => {
                    let items = vec![MenuItem::act("Unmount", Icon::Exit, Action::App("eject".into(), d))];
                    cx.send(Action::Popup { x: m.x, y: m.y, items });
                }
                None if ui::hit(self.grid, m.x, m.y) => self.popup(m.x, m.y, false, cx),
                _ => {}
            },
            _ => {}
        }
    }

    fn paste(&mut self, s: &str, _cx: &mut Cx) {
        match self.focus {
            Focus::Address => self.address.insert(s),
            Focus::Search => {
                self.search.insert(s);
                self.filter();
            }
            Focus::Grid => {}
        }
    }

    fn command(&mut self, cmd: &str, value: &str, cx: &mut Cx) {
        let trash = trash_dir();
        let v = self.view;
        match cmd {
            "open" if self.selected => self.open(self.cursor, cx),
            "copy" => self.hold(false, cx),
            "cut" => self.hold(true, cx),
            "paste" => self.paste_files(cx),
            "delete" => self.delete(cx),
            "hidden" => self.set_view(FileView { hidden: !v.hidden, ..v }, cx),
            "view-toggle" => self.set_view(FileView { details: !v.details, ..v }, cx),
            "view-tiles" => self.set_view(FileView { details: false, ..v }, cx),
            "view-details" => self.set_view(FileView { details: true, ..v }, cx),
            "folders-first" => self.set_view(FileView { folders_first: !v.folders_first, ..v }, cx),
            "reverse" => self.set_view(FileView { reverse: !v.reverse, ..v }, cx),
            "sort-name" => self.set_view(FileView { sort: SortKey::Name, ..v }, cx),
            "sort-size" => self.set_view(FileView { sort: SortKey::Size, ..v }, cx),
            "sort-type" => self.set_view(FileView { sort: SortKey::Type, ..v }, cx),
            "sort-modified" => self.set_view(FileView { sort: SortKey::Modified, ..v }, cx),
            "extract-here" => self.extract(self.dir.clone(), false, self.chosen(), cx),
            "extract-folder" => self.extract(self.dir.clone(), true, self.chosen(), cx),
            "ask-extract" => {
                self.pending = self.chosen();
                let here = self.dir.to_string_lossy().into_owned();
                cx.send(Dialog::prompt("Extract To", "Folder to extract into:", &here, "extract-to"));
            }
            "extract-to" => {
                let to = value.trim();
                if !to.is_empty() {
                    let dir = self.dir.join(util::expand(to));
                    let items = std::mem::take(&mut self.pending);
                    self.extract(dir, false, items, cx);
                }
            }
            "ask-compress" => {
                self.pending = self.chosen();
                let name = match self.pending.as_slice() {
                    [] => return,
                    [one] if one.is_dir() => one.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    [one] => one.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                    _ => "Archive".into(),
                };
                let text = "Archive name (.zip, .tar.gz, .tar.xz, .7z):";
                cx.send(Dialog::prompt("Compress", text, &format!("{name}.zip"), "compress"));
            }
            "compress" => self.compress(value, cx),
            "eject" => self.eject(value.into(), cx),
            "wallpaper" => {
                if let Some(e) = self.current() {
                    let wallpaper = e.path.to_string_lossy().into_owned();
                    cx.send(Action::SetConfig(Box::new(Config { wallpaper, ..cx.cfg.clone() })));
                }
            }
            "trash" => {
                let r = self.chosen().iter().try_for_each(|p| trash_into(p, &trash));
                self.finish(r, cx);
            }
            "restore" => {
                let r = self.chosen().iter().try_for_each(|p| restore_from(p, &trash).map(|_| ()));
                self.finish(r, cx);
            }
            "destroy" => {
                let r = self.chosen().iter().try_for_each(|p| destroy(p, &trash));
                self.finish(r, cx);
            }
            "empty" => cx.send(Dialog::confirm(
                "Empty Trash",
                &format!("Delete all {} items in the trash for good?", self.all.len()),
                "Empty",
                Action::App("empty-now".into(), String::new()),
            )),
            "empty-now" => {
                let r = self.all.clone().iter().try_for_each(|e| destroy(&e.path, &trash));
                self.finish(r, cx);
            }
            "ask-rename" => {
                if let Some(e) = self.current().filter(|_| !self.in_trash()) {
                    cx.send(Dialog::prompt("Rename", "New name:", &e.name, "rename"));
                }
            }
            "ask-folder" => cx.send(Dialog::prompt("New Folder", "Name of the folder:", "New Folder", "folder")),
            "ask-file" => cx.send(Dialog::prompt("New File", "Name of the file:", "New File.txt", "file")),
            "rename" | "folder" | "file" => {
                let made = valid_name(value).and_then(|name| {
                    let to = self.dir.join(name);
                    if to.symlink_metadata().is_ok() {
                        bail!("{name} already exists");
                    }
                    match cmd {
                        "rename" => fs::rename(&self.current().context("nothing selected")?.path, &to)?,
                        "folder" => fs::create_dir(&to)?,
                        _ => fs::File::create_new(&to).map(|_| ())?,
                    }
                    Ok(to)
                });
                match made {
                    Ok(p) => {
                        self.reload();
                        self.highlight(&p);
                        self.follow();
                    }
                    Err(e) => cx.notify(format!("{e:#}")),
                }
            }
            _ => {}
        }
    }

    fn tick(&mut self, cx: &mut Cx) {
        while let Ok(done) = self.jobs.1.try_recv() {
            match done {
                Ok((message, new)) => {
                    cx.notify(message);
                    if new.parent() == Some(&self.dir) {
                        self.reload();
                        self.highlight(&new);
                        self.follow();
                    }
                }
                Err(e) => cx.notify(e),
            }
        }
        if self.devices.is_empty() && self.incoming.is_none() {
            self.refresh_devices(cx.waker);
        }
        if let Some(d) = self.incoming.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.devices = d;
            self.incoming = None;
        }
        if let Some(r) = self.mounting.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.mounting = None;
            match r {
                Ok(Some(p)) => self.go(p),
                Ok(None) => cx.notify("The device can be removed"),
                Err(e) => cx.notify(e),
            }
            self.refresh_devices(cx.waker);
        }
        if self.checked.elapsed() > Duration::from_secs(2) {
            self.checked = Instant::now();
            if self.dir.metadata().and_then(|m| m.modified()).ok() != self.read_at && self.focus != Focus::Address {
                let at = self.shown.get(self.cursor).map(|e| e.path.clone());
                self.reload();
                if let Some(p) = at {
                    self.select(&p);
                }
            }
            if self.incoming.is_none() {
                self.refresh_devices(cx.waker);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexus7-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn trash_and_restore_round_trip() {
        let d = scratch("trash");
        let trash = d.join("Trash");
        let f = d.join("a b%é.txt");
        fs::write(&f, "x").unwrap();
        trash_into(&f, &trash).unwrap();
        assert!(!f.exists());
        fs::write(&f, "newer").unwrap();
        let back = restore_from(&trash.join("files").join("a b%é.txt"), &trash).unwrap();
        // The newer file with the same name is kept.
        assert_eq!(back, d.join("a b%é (2).txt"));
        assert_eq!(fs::read_to_string(&f).unwrap(), "newer");
        assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 0);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn copies_trees_without_overwriting() {
        let d = scratch("copy");
        fs::create_dir_all(d.join("src/in")).unwrap();
        fs::write(d.join("src/in/f"), "1").unwrap();
        assert!(copy_into(&d.join("src"), &d.join("src/in")).is_err());
        assert_eq!(copy_into(&d.join("src"), &d).unwrap(), d.join("src (2)"));
        assert_eq!(fs::read_to_string(d.join("src (2)/in/f")).unwrap(), "1");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn urls_are_escaped() {
        assert_eq!(file_url(Path::new("/a b/#1")), "file:///a%20b/%231");
        assert_eq!(percent_decode("/a%20b/%231"), PathBuf::from("/a b/#1"));
    }
}

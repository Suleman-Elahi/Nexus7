//! Built-in programs and the interface between them and the desktop.
use crate::{
    config::Config,
    backend::Waker,
    icons::Icon,
    input::{KeyEv, MouseEv},
    platform::{PowerOp, Stats, VolumeChange},
    theme::Theme,
};
use ratatui::{buffer::Buffer, layout::Rect};
use std::path::PathBuf;

pub mod archive;
pub mod clipboard;
pub mod editor;
mod fileinfo;
pub mod files;
pub mod info;
pub mod monitor;
pub mod packages;
pub mod picture;
pub mod settings;
pub mod snake;
pub mod terminal;

#[derive(Clone, Debug, PartialEq)]
pub enum Launch {
    Terminal(TermSpec),
    Files(PathBuf),
    Editor(Option<PathBuf>),
    Picture(PathBuf),
    Settings(&'static str),
    Monitor,
    Packages,
    Snake,
    Clipboard,
    Shortcuts,
    Notices,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TermSpec {
    /// Empty for the user's shell.
    pub argv: Vec<String>,
    pub title: String,
    pub icon: Option<Icon>,
    pub cwd: Option<PathBuf>,
    /// Keep the window open after the program ends so its output can be read.
    pub hold: bool,
}

/// Requests from a program or menu to the desktop.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    Launch(Launch),
    /// Open with whatever suits the file type.
    OpenPath(PathBuf),
    /// Browser with an optional address.
    Browse(Option<String>),
    Gui(Vec<String>),
    RunDialog,
    Notify(String),
    SetConfig(Box<Config>),
    Dialog(Dialog),
    Popup { x: u16, y: u16, items: Vec<MenuItem> },
    /// Message to the program that opened the dialog or popup: command and value.
    App(String, String),
    Volume(VolumeChange),
    Power(PowerOp),
    Lock,
    /// Arrange the window that opened the popup.
    Window(WinOp),
    /// Close the window of the program that sent this.
    CloseWindow,
    Logout,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WinOp {
    Maximize,
    Left,
    Right,
    Minimize,
    Shade,
    Back,
    Workspace(usize),
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    pub title: String,
    pub text: String,
    /// Initial text of an input line. Its value is passed on through `Action::App`.
    pub input: Option<String>,
    /// The first button is the default; Esc picks the last.
    pub buttons: Vec<(String, Action)>,
}

impl Dialog {
    pub fn confirm(title: &str, text: &str, yes: &str, action: Action) -> Action {
        Action::Dialog(Dialog {
            title: title.into(),
            text: text.into(),
            input: None,
            buttons: vec![(yes.into(), action), ("Cancel".into(), Action::None)],
        })
    }
    /// Asks for a line of text delivered to the program as `App(cmd, text)`.
    pub fn prompt(title: &str, text: &str, initial: &str, cmd: &str) -> Action {
        Action::Dialog(Dialog {
            title: title.into(),
            text: text.into(),
            input: Some(initial.into()),
            buttons: vec![
                ("OK".into(), Action::App(cmd.into(), String::new())),
                ("Cancel".into(), Action::None),
            ],
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuItem {
    pub label: String,
    pub icon: Option<Icon>,
    pub kind: MenuKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuKind {
    Sub(Vec<MenuItem>),
    Act(Action),
    Separator,
}

impl MenuItem {
    pub fn act(label: &str, icon: Icon, action: Action) -> MenuItem {
        MenuItem { label: label.into(), icon: Some(icon), kind: MenuKind::Act(action) }
    }
    pub fn sub(label: &str, icon: Icon, items: Vec<MenuItem>) -> MenuItem {
        MenuItem { label: label.into(), icon: Some(icon), kind: MenuKind::Sub(items) }
    }
    pub fn separator() -> MenuItem {
        MenuItem { label: String::new(), icon: None, kind: MenuKind::Separator }
    }
    /// Command for the program that opens the popup.
    pub fn cmd(label: &str, icon: Icon, cmd: &str) -> MenuItem {
        MenuItem::act(label, icon, Action::App(cmd.into(), String::new()))
    }
}

/// What a program can see and do while handling an event.
pub struct Cx<'a> {
    pub theme: &'a Theme,
    pub cfg: &'a Config,
    pub stats: &'a Stats,
    pub focused: bool,
    pub clipboard: &'a mut String,
    /// Set when the clipboard text was replaced by a program.
    pub clipboard_dirty: &'a mut bool,
    pub actions: &'a mut Vec<Action>,
    pub waker: &'a Waker,
}

impl Cx<'_> {
    /// Replaces the clipboard text and marks it for sharing with GUI programs.
    pub fn set_clipboard(&mut self, s: String) {
        *self.clipboard = s;
        *self.clipboard_dirty = true;
    }
    pub fn send(&mut self, a: Action) {
        self.actions.push(a);
    }
    pub fn notify(&mut self, s: impl Into<String>) {
        self.send(Action::Notify(s.into()));
    }
}

pub trait App {
    fn title(&self) -> String;
    /// Short name for the task list.
    fn name(&self) -> String;
    fn icon(&self) -> Icon;
    /// Preferred outer size in cells.
    fn size(&self) -> (u16, u16);
    fn min_size(&self) -> (u16, u16) {
        (24, 8)
    }
    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx);
    fn key(&mut self, _k: &KeyEv, _cx: &mut Cx) {}
    /// Mouse event inside `area`; drags continue outside of it.
    fn mouse(&mut self, _m: &MouseEv, _area: Rect, _cx: &mut Cx) {}
    fn paste(&mut self, _s: &str, _cx: &mut Cx) {}
    /// Opens the right-click menu for what the keyboard is on.
    fn context_menu(&mut self, _area: Rect, _cx: &mut Cx) {}
    /// Set when Shift+F10 means something to the program itself.
    fn keeps_shift_f10(&self) -> bool {
        false
    }
    /// The pointer moved off the content it was over.
    fn pointer_left(&mut self) {}
    /// Result of a dialog or popup this program opened.
    fn command(&mut self, _cmd: &str, _value: &str, _cx: &mut Cx) {}
    /// Called on every pass of the main loop.
    fn tick(&mut self, _cx: &mut Cx) {}
    /// How soon `tick` must run again.
    fn wants_tick(&self) -> Option<std::time::Duration> {
        None
    }
    /// Lines drawn at the edge are joined to the window frame.
    fn joins_frame(&self) -> bool {
        true
    }
    fn wants_processes(&self) -> bool {
        false
    }
    /// Asked before closing. Return `false` after opening a dialog to keep the window.
    fn close(&mut self, _cx: &mut Cx) -> bool {
        true
    }
}

pub fn open(what: Launch, cfg: &Config, waker: &Waker) -> anyhow::Result<Box<dyn App>> {
    Ok(match what {
        Launch::Terminal(spec) => Box::new(terminal::TerminalApp::new(spec, cfg, waker)?),
        Launch::Files(p) => Box::new(files::Files::new(p)),
        Launch::Editor(p) => Box::new(editor::Editor::new(p)?),
        Launch::Picture(p) => Box::new(picture::Picture::new(p)?),
        Launch::Settings(page) => Box::new(settings::Settings::new(page, cfg)),
        Launch::Monitor => Box::new(monitor::Monitor::default()),
        Launch::Packages => Box::new(packages::Packages::new(waker)),
        Launch::Snake => Box::new(snake::Snake::default()),
        Launch::Clipboard => Box::new(clipboard::Clipboard::default()),
        Launch::Shortcuts => Box::new(info::Info::new(info::Page::Shortcuts)),
        Launch::Notices => Box::new(info::Info::new(info::Page::Notices)),
    })
}

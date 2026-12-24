//! Key translation for the KMS display through libxkbcommon.
use crate::{
    config::Config,
    input::{Key, KeyEv, Mods},
};
use anyhow::{Result, bail};
use std::{
    ffi::CString,
    ptr,
    time::{Duration, Instant},
};
use xkbcommon_dl as xkb;
use xkb::{xkb_compose_feed_result, xkb_compose_status, xkb_key_direction, xkb_state_component};

pub enum Pressed {
    Key(KeyEv),
    SwitchVt(i32),
}

pub struct Keyboard {
    lib: &'static xkb::XkbCommon,
    compose_lib: Option<&'static xkb::XkbCommonCompose>,
    ctx: *mut xkb::xkb_context,
    keymap: *mut xkb::xkb_keymap,
    state: *mut xkb::xkb_state,
    compose: *mut xkb::xkb_compose_state,
    layout: (String, String, &'static str),
    /// Which of the layouts is in use.
    group: u32,
    delay: Duration,
    interval: Duration,
    held: Option<(u32, KeyEv, Instant)>,
    /// Super is down and nothing else was pressed since.
    super_tap: bool,
}

impl Keyboard {
    pub fn new(cfg: &Config) -> Result<Keyboard> {
        let Some(lib) = xkb::xkbcommon_option() else { bail!("libxkbcommon.so.0 is not installed") };
        // SAFETY: plain constructor call; the result is checked before use.
        let ctx = unsafe { (lib.xkb_context_new)(xkb::xkb_context_flags::XKB_CONTEXT_NO_FLAGS) };
        if ctx.is_null() {
            bail!("cannot create an xkb context");
        }
        let mut kb = Keyboard {
            lib,
            compose_lib: xkb::xkbcommon_compose_option(),
            ctx,
            keymap: ptr::null_mut(),
            state: ptr::null_mut(),
            compose: ptr::null_mut(),
            layout: Default::default(),
            group: 0,
            delay: Duration::ZERO,
            interval: Duration::ZERO,
            held: None,
            super_tap: false,
        };
        kb.init_compose();
        kb.configure(cfg);
        if kb.state.is_null() {
            bail!("no usable keyboard layout");
        }
        Ok(kb)
    }

    fn init_compose(&mut self) {
        let Some(lib) = self.compose_lib else { return };
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "C".into());
        let Ok(locale) = CString::new(locale) else { return };
        // SAFETY: `ctx` is live and `locale` outlives the call; a null table is checked.
        unsafe {
            let table = (lib.xkb_compose_table_new_from_locale)(
                self.ctx,
                locale.as_ptr(),
                xkb::xkb_compose_compile_flags::XKB_COMPOSE_COMPILE_NO_FLAGS,
            );
            if !table.is_null() {
                self.compose =
                    (lib.xkb_compose_state_new)(table, xkb::xkb_compose_state_flags::XKB_COMPOSE_STATE_NO_FLAGS);
                (lib.xkb_compose_table_unref)(table);
            }
        }
    }

    pub fn configure(&mut self, cfg: &Config) {
        self.delay = Duration::from_millis(cfg.key_repeat_delay.clamp(100, 2000) as u64);
        self.interval = Duration::from_millis(1000 / cfg.key_repeat_rate.clamp(1, 100) as u64);
        let wanted = cfg.xkb();
        if self.layout == wanted && !self.state.is_null() {
            return;
        }
        for (layout, variant, options) in [wanted.clone(), ("us".into(), String::new(), "")] {
            let (Ok(layout), Ok(variant), Ok(options)) =
                (CString::new(layout), CString::new(variant), CString::new(options))
            else {
                continue;
            };
            let names = xkb::xkb_rule_names {
                rules: ptr::null(),
                model: ptr::null(),
                layout: layout.as_ptr(),
                variant: variant.as_ptr(),
                options: options.as_ptr(),
            };
            // SAFETY: the strings in `names` outlive the call; old objects are released once.
            unsafe {
                let keymap = (self.lib.xkb_keymap_new_from_names)(
                    self.ctx,
                    &names,
                    xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
                );
                if keymap.is_null() {
                    continue;
                }
                self.release_keymap();
                self.keymap = keymap;
                self.state = (self.lib.xkb_state_new)(keymap);
            }
            break;
        }
        self.layout = wanted;
        self.group = 0;
    }

    /// Forgets held keys, used when input was handed to another program.
    pub fn reset(&mut self) {
        self.held = None;
        self.super_tap = false;
        // SAFETY: `keymap` is live for as long as `self`.
        unsafe {
            if !self.state.is_null() {
                (self.lib.xkb_state_unref)(self.state);
            }
            self.state = (self.lib.xkb_state_new)(self.keymap);
            if !self.state.is_null() {
                (self.lib.xkb_state_update_mask)(self.state, 0, 0, 0, 0, 0, self.group);
            }
        }
    }

    /// The character the first layout has on this key, for shortcuts typed while a layout
    /// without Latin letters is in use.
    fn latin(&self, code: u32, sym: u32, mods: Mods) -> Option<char> {
        let other_script = (0x100..0xfd00).contains(&sym) || sym >= 0x0100_0000;
        if !(other_script && (mods.ctrl || mods.alt || mods.logo)) {
            return None;
        }
        let mut syms = ptr::null();
        // SAFETY: `keymap` is live; the returned array belongs to it and is read at once.
        unsafe {
            let n = (self.lib.xkb_keymap_key_get_syms_by_level)(self.keymap, code, 0, 0, &mut syms);
            if n < 1 || syms.is_null() {
                return None;
            }
            char::from_u32(*syms).filter(char::is_ascii_graphic)
        }
    }

    fn release_keymap(&mut self) {
        // SAFETY: both pointers are owned by `self` and nulled after release.
        unsafe {
            if !self.state.is_null() {
                (self.lib.xkb_state_unref)(self.state);
            }
            if !self.keymap.is_null() {
                (self.lib.xkb_keymap_unref)(self.keymap);
            }
        }
        self.state = ptr::null_mut();
        self.keymap = ptr::null_mut();
    }

    pub fn mods(&self) -> Mods {
        // SAFETY: `state` is live and the names are NUL-terminated.
        let on = |name: &std::ffi::CStr| unsafe {
            (self.lib.xkb_state_mod_name_is_active)(
                self.state,
                name.as_ptr(),
                xkb_state_component::XKB_STATE_MODS_EFFECTIVE,
            ) > 0
        };
        Mods { ctrl: on(c"Control"), alt: on(c"Mod1"), shift: on(c"Shift"), logo: on(c"Mod4") }
    }

    pub fn key(&mut self, evdev: u32, down: bool) -> Option<Pressed> {
        let code = evdev + 8;
        // SAFETY: `state` is live.
        let sym = unsafe { (self.lib.xkb_state_key_get_one_sym)(self.state, code) };
        let mods = self.mods();
        let dir = if down { xkb_key_direction::XKB_KEY_DOWN } else { xkb_key_direction::XKB_KEY_UP };
        // SAFETY: as above.
        unsafe { (self.lib.xkb_state_update_key)(self.state, code, dir) };

        let is_super = matches!(sym, 0xffeb | 0xffec);
        if !down {
            if self.held.is_some_and(|h| h.0 == code) {
                self.held = None;
            }
            let tapped = is_super && std::mem::take(&mut self.super_tap);
            return tapped.then(|| Pressed::Key(KeyEv::plain(Key::Super)));
        }
        self.super_tap = is_super;
        // SAFETY: `state` is live.
        let group = unsafe {
            (self.lib.xkb_state_serialize_layout)(self.state, xkb_state_component::XKB_STATE_LAYOUT_EFFECTIVE)
        };
        if group != self.group {
            self.group = group;
            return Some(Pressed::Key(KeyEv::plain(Key::Layout(group as u8))));
        }
        if let n @ 0x1008_fe01..=0x1008_fe0c = sym {
            return Some(Pressed::SwitchVt((n - 0x1008_fe00) as i32));
        }
        let key = match named(sym) {
            Some(Key::Tab) if mods.shift => Key::BackTab,
            Some(k) => k,
            None => Key::Char(match self.latin(code, sym, mods) {
                Some(c) => c,
                None => self.character(code, sym, mods)?,
            }),
        };
        let ev = KeyEv { key, mods };
        // SAFETY: `keymap` is live.
        if unsafe { (self.lib.xkb_keymap_key_repeats)(self.keymap, code) } != 0 {
            self.held = Some((code, ev, Instant::now() + self.delay));
        }
        Some(Pressed::Key(ev))
    }

    fn character(&mut self, code: u32, sym: u32, mods: Mods) -> Option<char> {
        let mut buf = [0u8; 16];
        if let Some(lib) = self.compose_lib
            && !self.compose.is_null()
        {
            // SAFETY: the compose state is live and `buf` is passed with its length.
            unsafe {
                if (lib.xkb_compose_state_feed)(self.compose, sym) == xkb_compose_feed_result::XKB_COMPOSE_FEED_ACCEPTED {
                    match (lib.xkb_compose_state_get_status)(self.compose) {
                        xkb_compose_status::XKB_COMPOSE_COMPOSING | xkb_compose_status::XKB_COMPOSE_CANCELLED => {
                            return None;
                        }
                        xkb_compose_status::XKB_COMPOSE_COMPOSED => {
                            let n = (lib.xkb_compose_state_get_utf8)(self.compose, buf.as_mut_ptr().cast(), buf.len());
                            return first_char(&buf, n);
                        }
                        _ => {}
                    }
                }
            }
        }
        // With Ctrl held xkb returns control codes, so take the plain keysym instead.
        if mods.ctrl {
            return match sym {
                0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
                0x0100_0100..=0x0110_ffff => char::from_u32(sym - 0x0100_0000),
                _ => None,
            };
        }
        // SAFETY: `state` is live and `buf` is passed with its length.
        let n = unsafe { (self.lib.xkb_state_key_get_utf8)(self.state, code, buf.as_mut_ptr().cast(), buf.len()) };
        first_char(&buf, n).filter(|c| !c.is_control())
    }

    /// Time until the held key repeats.
    pub fn repeat_in(&self) -> Option<Duration> {
        self.held.map(|h| h.2.saturating_duration_since(Instant::now()))
    }

    pub fn repeat(&mut self) -> Option<KeyEv> {
        let (code, ev, at) = self.held?;
        let now = Instant::now();
        (now >= at).then(|| {
            self.held = Some((code, ev, now + self.interval));
            ev
        })
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        self.release_keymap();
        // SAFETY: owned pointers released exactly once.
        unsafe {
            if let Some(lib) = self.compose_lib
                && !self.compose.is_null()
            {
                (lib.xkb_compose_state_unref)(self.compose);
            }
            (self.lib.xkb_context_unref)(self.ctx);
        }
    }
}

fn first_char(buf: &[u8], n: i32) -> Option<char> {
    std::str::from_utf8(buf.get(..usize::try_from(n).ok()?)?).ok()?.chars().next()
}

/// X11 keysym values from `keysymdef.h` and `XF86keysym.h`.
fn named(sym: u32) -> Option<Key> {
    Some(match sym {
        0xff0d | 0xff8d => Key::Enter,
        0xff1b => Key::Esc,
        0xff08 => Key::Backspace,
        0xff09 => Key::Tab,
        0xfe20 => Key::BackTab,
        0xff50 | 0xff95 => Key::Home,
        0xff51 | 0xff96 => Key::Left,
        0xff52 | 0xff97 => Key::Up,
        0xff53 | 0xff98 => Key::Right,
        0xff54 | 0xff99 => Key::Down,
        0xff55 | 0xff9a => Key::PageUp,
        0xff56 | 0xff9b => Key::PageDown,
        0xff57 | 0xff9c => Key::End,
        0xff63 | 0xff9e => Key::Insert,
        0xffff | 0xff9f => Key::Delete,
        0xff61 => Key::PrintScreen,
        0xff67 => Key::Menu,
        0xffbe..=0xffc9 => Key::F((sym - 0xffbd) as u8),
        0x1008_ff11 => Key::VolumeDown,
        0x1008_ff12 => Key::Mute,
        0x1008_ff13 => Key::VolumeUp,
        0x1008_ff02 => Key::BrightnessUp,
        0x1008_ff03 => Key::BrightnessDown,
        _ => return None,
    })
}

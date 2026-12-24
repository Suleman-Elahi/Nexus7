//! Direct display on the Linux console: DRM dumb buffers, libinput and VT switching.
use super::{Raw, Screen, Waker, keyboard::{Keyboard, Pressed}};
use crate::{config::Config, input::Button, raster::PxRect};
use anyhow::{Context, Result, bail};
use drm::{
    Device as _,
    buffer::{Buffer as _, DrmFourcc},
    control::{ClipRect, Device as _, connector, crtc, dumbbuffer::{DumbBuffer, DumbMapping}, framebuffer},
};
use input::{
    Libinput, LibinputInterface,
    event::{
        DeviceEvent, EventTrait, KeyboardEvent, PointerEvent,
        keyboard::{KeyState, KeyboardEventTrait},
        pointer::{Axis, ButtonState, PointerScrollEvent},
    },
};
use std::{
    cell::Cell,
    fs::{File, OpenOptions},
    os::{fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd}, unix::fs::OpenOptionsExt},
    path::Path,
    rc::Rc,
    sync::{Arc, atomic::{AtomicI32, Ordering}},
    time::{Duration, Instant},
};

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Card {}
impl drm::control::Device for Card {}

struct Output {
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: drm::control::Mode,
    fb: framebuffer::Handle,
    pitch: usize,
    // Declared before `buffer` so the mapping is dropped first.
    map: DumbMapping<'static>,
    buffer: DumbBuffer,
}

impl Output {
    fn size(&self) -> (usize, usize) {
        let (w, h) = self.mode.size();
        (w as usize, h as usize)
    }
}

/// Write end of the self-pipe used by signal handlers and wakers.
static PIPE: AtomicI32 = AtomicI32::new(-1);

fn poke(byte: u8) {
    let fd = PIPE.load(Ordering::Relaxed);
    // SAFETY: write(2) is async-signal-safe; a full or closed pipe is harmless.
    unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
}

extern "C" fn on_signal(sig: i32) {
    poke(match sig {
        libc::SIGUSR1 => b'r',
        libc::SIGUSR2 => b'a',
        _ => b'q',
    });
}

const KDSETMODE: libc::c_ulong = 0x4B3A;
const KDGKBMODE: libc::c_ulong = 0x4B44;
const KDSKBMODE: libc::c_ulong = 0x4B45;
const VT_SETMODE: libc::c_ulong = 0x5602;
const VT_RELDISP: libc::c_ulong = 0x5605;
const VT_ACTIVATE: libc::c_ulong = 0x5606;
const KD_TEXT: libc::c_int = 0;
const KD_GRAPHICS: libc::c_int = 1;
const K_OFF: libc::c_int = 4;
const K_UNICODE: libc::c_int = 3;

#[repr(C)]
#[derive(Default)]
struct VtMode {
    mode: libc::c_char,
    waitv: libc::c_char,
    relsig: libc::c_short,
    acqsig: libc::c_short,
    frsig: libc::c_short,
}

/// The console the program runs on, switched to graphics while in use.
struct Vt {
    tty: File,
    kb_mode: libc::c_int,
}

impl Vt {
    fn open() -> Result<Vt> {
        let tty = OpenOptions::new().read(true).write(true).open("/dev/tty").context("no controlling terminal")?;
        let mut kb_mode = 0;
        // SAFETY: KDGKBMODE stores one int and fails with ENOTTY on anything but a console.
        if unsafe { libc::ioctl(tty.as_raw_fd(), KDGKBMODE, &mut kb_mode) } != 0 {
            bail!("not running on a Linux virtual console");
        }
        // Left off by a desktop that was killed: restoring that would leave a dead keyboard.
        if kb_mode == K_OFF {
            kb_mode = K_UNICODE;
        }
        Ok(Vt { tty, kb_mode })
    }

    fn ctl(&self, req: libc::c_ulong, arg: libc::c_int) {
        // SAFETY: every request passed here takes a plain integer argument.
        unsafe { libc::ioctl(self.tty.as_raw_fd(), req, arg as libc::c_long) };
    }

    fn grab(&self) {
        self.ctl(KDSKBMODE, K_OFF);
        self.ctl(KDSETMODE, KD_GRAPHICS);
        let mode = VtMode { mode: 1, relsig: libc::SIGUSR1 as _, acqsig: libc::SIGUSR2 as _, ..VtMode::default() };
        // SAFETY: `mode` has the kernel's `struct vt_mode` layout.
        unsafe { libc::ioctl(self.tty.as_raw_fd(), VT_SETMODE, &mode) };
    }

    fn release(&self) {
        let mode = VtMode::default();
        // SAFETY: as in `grab`.
        unsafe { libc::ioctl(self.tty.as_raw_fd(), VT_SETMODE, &mode) };
        self.ctl(KDSETMODE, KD_TEXT);
        self.ctl(KDSKBMODE, self.kb_mode);
        // Keys pressed on the desktop must not reach the login shell.
        // SAFETY: tcflush only takes the descriptor.
        unsafe { libc::tcflush(self.tty.as_raw_fd(), libc::TCIFLUSH) };
    }
}

#[derive(Default)]
struct Access {
    keyboards: Cell<usize>,
    denied: Cell<usize>,
}

struct Opener(Rc<Access>);

impl LibinputInterface for Opener {
    fn open_restricted(&mut self, path: &Path, flags: i32) -> Result<OwnedFd, i32> {
        OpenOptions::new()
            .custom_flags(flags)
            .read(true)
            .write(flags & libc::O_ACCMODE == libc::O_RDWR)
            .open(path)
            .map(OwnedFd::from)
            .map_err(|e| {
                self.0.denied.set(self.0.denied.get() + 1);
                e.raw_os_error().unwrap_or(libc::EIO)
            })
    }
    fn close_restricted(&mut self, fd: OwnedFd) {
        drop(fd);
    }
}

pub struct KmsScreen {
    outputs: Vec<Output>,
    card: Card,
    vt: Vt,
    libinput: Libinput,
    access: Rc<Access>,
    keyboard: Keyboard,
    pipe: File,
    active: bool,
    blanked: bool,
    cfg: Config,
    scroll: f64,
    last_probe: Instant,
}

impl KmsScreen {
    pub fn new(cfg: &Config) -> Result<KmsScreen> {
        let vt = Vt::open()?;
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for both descriptors, which are owned below.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error()).context("pipe");
        }
        PIPE.store(fds[1], Ordering::Relaxed);
        // SAFETY: fresh descriptor owned by nothing else.
        let pipe = unsafe { <File as std::os::fd::FromRawFd>::from_raw_fd(fds[0]) };

        let access = Rc::new(Access::default());
        let mut libinput = Libinput::new_with_udev(Opener(access.clone()));
        if libinput.udev_assign_seat("seat0").is_err() {
            bail!("libinput cannot use seat0");
        }
        let keyboard = Keyboard::new(cfg)?;
        let card = open_card()?;
        let mut s = KmsScreen {
            outputs: vec![],
            card,
            vt,
            libinput,
            access,
            keyboard,
            pipe,
            active: true,
            blanked: false,
            cfg: cfg.clone(),
            scroll: 0.0,
            last_probe: Instant::now(),
        };
        s.read_input(&mut vec![])?;
        // Taking the console keyboard away without a working replacement would lock the user out.
        if s.access.keyboards.get() == 0 && s.access.denied.get() > 0 {
            bail!("no permission to read keyboards; add your user to the `input` group and log in again");
        }
        s.setup_outputs()?;
        for sig in [libc::SIGUSR1, libc::SIGUSR2, libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            // SAFETY: the handler only performs an async-signal-safe write.
            unsafe { libc::signal(sig, on_signal as *const () as libc::sighandler_t) };
        }
        s.vt.grab();
        Ok(s)
    }

    /// Finds a mode, CRTC and buffer for every connected monitor.
    fn setup_outputs(&mut self) -> Result<()> {
        self.drop_outputs();
        let res = self.card.resource_handles()?;
        let mut used: Vec<crtc::Handle> = vec![];
        for &handle in res.connectors() {
            let Ok(info) = self.card.get_connector(handle, true) else { continue };
            if info.state() != connector::State::Connected {
                continue;
            }
            let preferred = |m: &&drm::control::Mode| m.mode_type().contains(drm::control::ModeTypeFlags::PREFERRED);
            let Some(&mode) = info.modes().iter().find(preferred).or(info.modes().first()) else { continue };
            let current = info.current_encoder().and_then(|e| self.card.get_encoder(e).ok()?.crtc());
            let possible = info
                .encoders()
                .iter()
                .filter_map(|&e| self.card.get_encoder(e).ok())
                .flat_map(|e| res.filter_crtcs(e.possible_crtcs()));
            let Some(crtc) = current.into_iter().chain(possible).find(|c| !used.contains(c)) else { continue };
            match self.make_output(handle, crtc, mode) {
                Ok(o) => {
                    used.push(crtc);
                    self.outputs.push(o);
                }
                Err(e) => eprintln!("nexus7: monitor {:?}: {e:#}", info.interface()),
            }
        }
        if self.outputs.is_empty() {
            bail!("no usable monitor");
        }
        Ok(())
    }

    fn make_output(&self, connector: connector::Handle, crtc: crtc::Handle, mode: drm::control::Mode) -> Result<Output> {
        let (w, h) = mode.size();
        let mut buffer = self
            .card
            .create_dumb_buffer((w.into(), h.into()), DrmFourcc::Xrgb8888, 32)
            .context("framebuffer allocation")?;
        let fb = self.card.add_framebuffer(&buffer, 24, 32)?;
        let map = self.card.map_dumb_buffer(&mut buffer)?;
        // SAFETY: the mapping is independent of `buffer`'s address and `Output` drops it before
        // the buffer is destroyed; only the borrow is extended.
        let map = unsafe { std::mem::transmute::<DumbMapping<'_>, DumbMapping<'static>>(map) };
        self.card.set_crtc(crtc, Some(fb), (0, 0), &[connector], Some(mode)).context("setting the video mode")?;
        Ok(Output { connector, crtc, mode, fb, pitch: buffer.pitch() as usize, map, buffer })
    }

    fn drop_outputs(&mut self) {
        for o in self.outputs.drain(..) {
            let Output { map, buffer, fb, .. } = o;
            drop(map);
            let _ = self.card.destroy_framebuffer(fb);
            let _ = self.card.destroy_dumb_buffer(buffer);
        }
    }

    fn monitors_changed(&self) -> bool {
        let Ok(res) = self.card.resource_handles() else { return false };
        let now: Vec<_> = res
            .connectors()
            .iter()
            .filter(|&&c| {
                self.card.get_connector(c, false).is_ok_and(|i| i.state() == connector::State::Connected && !i.modes().is_empty())
            })
            .copied()
            .collect();
        !now.is_empty() && (now.len() != self.outputs.len() || self.outputs.iter().any(|o| !now.contains(&o.connector)))
    }

    fn tune(&self, dev: &mut input::Device) {
        let _ = dev.config_accel_set_speed(self.cfg.mouse_speed.clamp(-1.0, 1.0));
        let _ = dev.config_scroll_set_natural_scroll_enabled(self.cfg.natural_scroll);
        if dev.config_tap_finger_count() > 0 {
            let _ = dev.config_tap_set_enabled(self.cfg.tap_to_click);
        }
    }

    fn read_input(&mut self, out: &mut Vec<Raw>) -> Result<()> {
        self.libinput.dispatch().context("libinput")?;
        while let Some(ev) = self.libinput.next() {
            match ev {
                input::Event::Device(DeviceEvent::Added(e)) => {
                    let mut dev = e.device();
                    if dev.has_capability(input::DeviceCapability::Keyboard) {
                        self.access.keyboards.set(self.access.keyboards.get() + 1);
                    }
                    self.tune(&mut dev);
                }
                input::Event::Keyboard(KeyboardEvent::Key(k)) => {
                    match self.keyboard.key(k.key(), k.key_state() == KeyState::Pressed) {
                        Some(Pressed::Key(k)) => out.push(Raw::Key(k)),
                        Some(Pressed::SwitchVt(n)) => self.vt.ctl(VT_ACTIVATE, n),
                        None => {}
                    }
                    out.push(Raw::Mods(self.keyboard.mods()));
                }
                input::Event::Pointer(p) => self.pointer(p, out),
                _ => {}
            }
        }
        Ok(())
    }

    fn pointer(&mut self, ev: PointerEvent, out: &mut Vec<Raw>) {
        let lines = match ev {
            PointerEvent::Motion(m) => {
                // Keeps pointer speed comparable on high-resolution screens.
                let k = (self.size().1 as f64 / 1080.0).max(1.0);
                out.push(Raw::MoveBy(m.dx() * k, m.dy() * k));
                return;
            }
            PointerEvent::MotionAbsolute(m) => {
                out.push(Raw::MoveTo(m.absolute_x_transformed(10_000) / 1e4, m.absolute_y_transformed(10_000) / 1e4));
                return;
            }
            PointerEvent::Button(b) => {
                let which = match b.button() {
                    0x110 => Button::Left,
                    0x111 => Button::Right,
                    0x112 => Button::Middle,
                    _ => return,
                };
                out.push(Raw::Button(which, b.button_state() == ButtonState::Pressed));
                return;
            }
            PointerEvent::ScrollWheel(s) if s.has_axis(Axis::Vertical) => s.scroll_value_v120(Axis::Vertical) / 120.0,
            PointerEvent::ScrollFinger(s) if s.has_axis(Axis::Vertical) => s.scroll_value(Axis::Vertical) / 15.0,
            PointerEvent::ScrollContinuous(s) if s.has_axis(Axis::Vertical) => s.scroll_value(Axis::Vertical) / 15.0,
            _ => return,
        };
        self.scroll += lines;
        let whole = self.scroll.trunc();
        self.scroll -= whole;
        if whole != 0.0 {
            out.push(Raw::Wheel(whole as i32));
        }
    }

    fn leave(&mut self) {
        if self.active {
            self.active = false;
            self.libinput.suspend();
            self.keyboard.reset();
            let _ = self.card.release_master_lock();
        }
    }

    fn enter(&mut self) -> Result<()> {
        // The previous owner may still be closing the device when its process exits.
        let deadline = Instant::now() + Duration::from_secs(3);
        while let Err(e) = self.card.acquire_master_lock() {
            if Instant::now() > deadline {
                return Err(e).context("getting the display back");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        self.active = true;
        let _ = self.libinput.resume();
        // Setting the outputs up again turns the monitors on.
        self.blanked = false;
        self.setup_outputs()
    }
}

fn open_card() -> Result<Card> {
    let mut paths: Vec<_> = std::fs::read_dir("/dev/dri")
        .context("no graphics device (/dev/dri is missing)")?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("card")))
        .collect();
    paths.sort();
    let mut problem = anyhow::anyhow!("no graphics card with a connected monitor");
    for path in paths {
        let file = match OpenOptions::new().read(true).write(true).custom_flags(libc::O_CLOEXEC).open(&path) {
            Ok(f) => f,
            Err(e) => {
                problem = anyhow::Error::new(e).context(format!("opening {} (is your user in the `video` group?)", path.display()));
                continue;
            }
        };
        let card = Card(file);
        let connected = card.resource_handles().is_ok_and(|r| {
            r.connectors().iter().any(|&c| card.get_connector(c, true).is_ok_and(|i| i.state() == connector::State::Connected))
        });
        if !connected {
            continue;
        }
        match card.acquire_master_lock() {
            Ok(()) => return Ok(card),
            Err(e) => problem = anyhow::Error::new(e).context(format!("{} is in use by another display server", path.display())),
        }
    }
    Err(problem)
}

impl Screen for KmsScreen {
    fn active(&self) -> bool {
        self.active
    }

    fn set_blank(&mut self, off: bool) -> Result<()> {
        if !self.active || off == self.blanked {
            return Ok(());
        }
        self.blanked = off;
        for o in &self.outputs {
            let done = if off {
                self.card.set_crtc(o.crtc, None, (0, 0), &[], None)
            } else {
                self.card.set_crtc(o.crtc, Some(o.fb), (0, 0), &[o.connector], Some(o.mode))
            };
            // A monitor that will not switch is no reason to end the desktop.
            if let Err(e) = done {
                eprintln!("nexus7: switching a monitor {}: {e}", if off { "off" } else { "on" });
            }
        }
        Ok(())
    }

    fn waker(&self) -> Waker {
        Arc::new(|| poke(b'w'))
    }

    fn size(&self) -> (usize, usize) {
        self.outputs.first().map_or((1024, 768), Output::size)
    }

    fn configure(&mut self, cfg: &Config) -> Result<()> {
        let pointer_changed = (cfg.mouse_speed, cfg.natural_scroll, cfg.tap_to_click)
            != (self.cfg.mouse_speed, self.cfg.natural_scroll, self.cfg.tap_to_click);
        self.cfg = cfg.clone();
        self.keyboard.configure(cfg);
        if pointer_changed && self.active {
            // Re-adding the devices sends every one of them through `tune` again.
            self.libinput.suspend();
            let _ = self.libinput.resume();
        }
        Ok(())
    }

    fn present(&mut self, frame: &[u32], w: usize, h: usize, rects: &[PxRect]) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        for (i, o) in self.outputs.iter_mut().enumerate() {
            let (ow, oh) = o.size();
            let pitch = o.pitch;
            let map: &mut [u8] = o.map.as_mut();
            if i == 0 && (ow, oh) == (w, h) {
                for r in rects {
                    for y in r.y0..r.y1 {
                        let dst = &mut map[y * pitch + r.x0 * 4..y * pitch + r.x1 * 4];
                        for (d, s) in dst.chunks_exact_mut(4).zip(&frame[y * w + r.x0..y * w + r.x1]) {
                            d.copy_from_slice(&s.to_ne_bytes());
                        }
                    }
                }
                let clips: Vec<_> =
                    rects.iter().map(|r| ClipRect::new(r.x0 as u16, r.y0 as u16, r.x1 as u16, r.y1 as u16)).collect();
                // Only needed by virtual and USB displays; others report ENOSYS.
                let _ = self.card.dirty_framebuffer(o.fb, &clips);
                continue;
            }
            // Further monitors mirror the first one, scaled to fit.
            let (dw, dh) = if ow * h <= oh * w { (ow, ow * h / w) } else { (oh * w / h, oh) };
            let (dx, dy) = ((ow - dw) / 2, (oh - dh) / 2);
            for y in 0..dh {
                let src = &frame[y * h / dh * w..][..w];
                let dst = &mut map[(y + dy) * pitch + dx * 4..][..dw * 4];
                for (x, d) in dst.chunks_exact_mut(4).enumerate() {
                    d.copy_from_slice(&src[x * w / dw].to_ne_bytes());
                }
            }
            let _ = self.card.dirty_framebuffer(o.fb, &[ClipRect::new(0, 0, ow as u16, oh as u16)]);
        }
        Ok(())
    }

    fn poll(&mut self, timeout: Duration) -> Result<Vec<Raw>> {
        let wait = self.keyboard.repeat_in().map_or(timeout, |r| r.min(timeout));
        let mut fds = [
            libc::pollfd { fd: self.pipe.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: self.libinput.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        let ms = wait.as_micros().div_ceil(1000) as i32;
        // SAFETY: `fds` is a valid array of its stated length; EINTR is treated as a timeout.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };

        let mut out = vec![];
        let mut buf = [0u8; 64];
        while let Ok(n @ 1..) = std::io::Read::read(&mut self.pipe, &mut buf) {
            for b in &buf[..n] {
                match b {
                    b'r' => {
                        self.leave();
                        self.vt.ctl(VT_RELDISP, 1);
                    }
                    b'a' => {
                        self.vt.ctl(VT_RELDISP, 2);
                        self.enter()?;
                        out.push(Raw::Resized);
                    }
                    b'q' => out.push(Raw::Quit),
                    _ => {}
                }
            }
        }
        if self.active {
            self.read_input(&mut out)?;
            out.extend(self.keyboard.repeat().map(Raw::Key));
            if !self.blanked && self.last_probe.elapsed() > Duration::from_secs(3) {
                self.last_probe = Instant::now();
                if self.monitors_changed() {
                    self.setup_outputs()?;
                    out.push(Raw::Resized);
                }
            }
        }
        Ok(out)
    }

    fn suspend(&mut self) -> Result<()> {
        self.leave();
        self.vt.release();
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        let taken = self.enter();
        self.vt.grab();
        taken
    }

    fn owns_display(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        let driver = self.card.get_driver().map(|d| d.name().to_string_lossy().into_owned()).unwrap_or_default();
        format!("kms/{driver} on {} monitor(s)", self.outputs.len())
    }
}

impl Drop for KmsScreen {
    fn drop(&mut self) {
        for o in &self.outputs {
            let _ = self.card.set_crtc(o.crtc, None, (0, 0), &[], None);
        }
        self.drop_outputs();
        let _ = self.card.release_master_lock();
        self.vt.release();
    }
}

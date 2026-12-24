//! A small seatd-protocol server: hands device files to one compositor (Cage) and takes
//! their master status away again, so the desktop can reappear while the compositor and
//! its program keep running. Implements the subset of the seatd protocol that libseat uses.
use anyhow::{Context, Result, bail};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        fs::OpenOptionsExt,
        io::{AsRawFd, RawFd},
        net::UnixStream,
    },
    path::{Path, PathBuf},
};

const CLIENT_OPEN_SEAT: u16 = 1;
const CLIENT_CLOSE_SEAT: u16 = 2;
const CLIENT_OPEN_DEVICE: u16 = 3;
const CLIENT_CLOSE_DEVICE: u16 = 4;
const CLIENT_DISABLE_SEAT: u16 = 5;
const CLIENT_SWITCH_SESSION: u16 = 6;
const CLIENT_PING: u16 = 7;

const EVENT: u16 = 1 << 15;
const SERVER_SEAT_OPENED: u16 = EVENT | 1;
const SERVER_SEAT_CLOSED: u16 = EVENT | 2;
const SERVER_DEVICE_OPENED: u16 = EVENT | 3;
const SERVER_DEVICE_CLOSED: u16 = EVENT | 4;
const SERVER_DISABLE_SEAT: u16 = EVENT | 5;
const SERVER_ENABLE_SEAT: u16 = EVENT | 6;
const SERVER_PONG: u16 = EVENT | 7;
const SERVER_SESSION_SWITCHED: u16 = EVENT | 8;
const SERVER_SEAT_DISABLED: u16 = EVENT | 9;
const SERVER_ERROR: u16 = EVENT | 0x7FFF;

// From libdrm and linux/input.h.
const DRM_IOCTL_SET_MASTER: libc::c_ulong = 0x641e;
const DRM_IOCTL_DROP_MASTER: libc::c_ulong = 0x641f;

/// Something the compositor asked for while we answered one of its messages.
#[derive(Debug)]
pub enum SeatEvent {
    /// Ctrl+Alt+Fn inside Cage: switch to this console.
    SwitchVt(i32),
    /// The compositor finished releasing the seat.
    DisableAck,
    /// The connection ended; the compositor is gone.
    Closed,
    Handled,
}

struct Device {
    fd: File,
    drm: bool,
    refs: i32,
}

/// Opens a device for the compositor; reports whether it is a DRM node.
type Opener = dyn Fn(&Path) -> Result<(File, bool)> + Send;

pub fn default_opener(path: &Path) -> Result<(File, bool)> {
    let s = path.to_str().context("device path is not UTF-8")?;
    let drm = s.starts_with("/dev/dri/");
    if !drm && !s.starts_with("/dev/input/event") {
        bail!("{s} is not a DRM or input device");
    }
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {s}"))?;
    if drm {
        // The client gets master over this file description, like seatd does it.
        // SAFETY: plain ioctl without arguments.
        unsafe { libc::ioctl(f.as_raw_fd(), DRM_IOCTL_SET_MASTER, 0) };
    }
    Ok((f, drm))
}

pub struct SeatServer {
    conn: UnixStream,
    devices: HashMap<i32, Device>,
    paths: HashMap<PathBuf, i32>,
    next_id: i32,
    enabled: bool,
    opener: Box<Opener>,
}

fn send_msg(conn: &mut UnixStream, op: u16, payload: &[u8], fd: Option<RawFd>) -> Result<()> {
    let mut msg = Vec::with_capacity(4 + payload.len());
    msg.extend_from_slice(&op.to_ne_bytes());
    msg.extend_from_slice(&(payload.len() as u16).to_ne_bytes());
    msg.extend_from_slice(payload);
    match fd {
        None => conn.write_all(&msg)?,
        Some(fd) => send_with_fd(conn, &msg, fd)?,
    }
    Ok(())
}

fn send_with_fd(conn: &UnixStream, data: &[u8], fd: RawFd) -> Result<()> {
    // SAFETY: the iovec points to `data`, the control buffer is large enough for one fd
    // and CMSG_* is used to lay it out; the descriptor stays open during the call.
    unsafe {
        let mut control = [0u8; 64];
        let mut iov = libc::iovec { iov_base: data.as_ptr() as *mut libc::c_void, iov_len: data.len() };
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(4) as usize;
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(4) as usize;
        std::ptr::write(libc::CMSG_DATA(cmsg).cast::<RawFd>(), fd);
        if libc::sendmsg(conn.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) < 0 {
            return Err(std::io::Error::last_os_error()).context("sending device");
        }
    }
    Ok(())
}

fn send_error(conn: &mut UnixStream, errno: i32) {
    let _ = send_msg(conn, SERVER_ERROR, &errno.to_ne_bytes(), None);
}

impl SeatServer {
    /// Answers the client's OPEN_SEAT and enables it right away.
    pub fn accept(conn: UnixStream, opener: Box<Opener>) -> Result<SeatServer> {
        let mut s = SeatServer { conn, devices: HashMap::new(), paths: HashMap::new(), next_id: 1, enabled: false, opener };
        let (op, _payload) = s.read_msg()?;
        if op != CLIENT_OPEN_SEAT {
            bail!("expected OPEN_SEAT, got {op}");
        }
        let mut name = b"seat0\0".to_vec();
        let mut p = (name.len() as u16).to_ne_bytes().to_vec();
        p.append(&mut name);
        send_msg(&mut s.conn, SERVER_SEAT_OPENED, &p, None)?;
        send_msg(&mut s.conn, SERVER_ENABLE_SEAT, &[], None)?;
        s.enabled = true;
        Ok(s)
    }

    fn read_msg(&mut self) -> Result<(u16, Vec<u8>)> {
        let mut header = [0u8; 4];
        self.conn.read_exact(&mut header).context("reading from the compositor")?;
        let (op, size) = (u16::from_ne_bytes([header[0], header[1]]), u16::from_ne_bytes([header[2], header[3]]));
        let mut payload = vec![0u8; size as usize];
        self.conn.read_exact(&mut payload)?;
        Ok((op, payload))
    }

    pub fn fd(&self) -> RawFd {
        self.conn.as_raw_fd()
    }

    /// Handles one message from the compositor.
    pub fn dispatch(&mut self) -> Result<SeatEvent> {
        let (op, payload) = match self.read_msg() {
            Ok(m) => m,
            Err(_) => return Ok(SeatEvent::Closed),
        };
        match op {
            CLIENT_PING => send_msg(&mut self.conn, SERVER_PONG, &[], None)?,
            CLIENT_CLOSE_SEAT => {
                send_msg(&mut self.conn, SERVER_SEAT_CLOSED, &[], None)?;
                return Ok(SeatEvent::Closed);
            }
            CLIENT_DISABLE_SEAT => {
                send_msg(&mut self.conn, SERVER_SEAT_DISABLED, &[], None)?;
                return Ok(SeatEvent::DisableAck);
            }
            CLIENT_SWITCH_SESSION => {
                let n = payload.first_chunk::<4>().map(|b| i32::from_ne_bytes(*b)).unwrap_or(0);
                send_msg(&mut self.conn, SERVER_SESSION_SWITCHED, &[], None)?;
                return Ok(SeatEvent::SwitchVt(n));
            }
            CLIENT_OPEN_DEVICE => {
                let len = payload.first_chunk::<2>().map(|b| u16::from_ne_bytes(*b) as usize).unwrap_or(0);
                let raw = payload.get(2..2 + len).unwrap_or(&[]);
                let path = String::from_utf8_lossy(raw).trim_end_matches('\0').to_string();
                match self.open_device(Path::new(&path)) {
                    Ok((id, fd)) => send_msg(&mut self.conn, SERVER_DEVICE_OPENED, &id.to_ne_bytes(), Some(fd))?,
                    Err(e) => {
                        eprintln!("nexus7: seat: {e:#}");
                        send_error(&mut self.conn, libc::EPERM);
                    }
                }
            }
            CLIENT_CLOSE_DEVICE => {
                let id = payload.first_chunk::<4>().map(|b| i32::from_ne_bytes(*b)).unwrap_or(-1);
                self.close_device(id);
                send_msg(&mut self.conn, SERVER_DEVICE_CLOSED, &[], None)?;
            }
            other => {
                eprintln!("nexus7: seat: unexpected message {other}");
                send_error(&mut self.conn, libc::EBADMSG);
            }
        }
        Ok(SeatEvent::Handled)
    }

    fn open_device(&mut self, path: &Path) -> Result<(i32, RawFd)> {
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(&id) = self.paths.get(&path) {
            let dev = self.devices.get_mut(&id).context("lost device")?;
            dev.refs += 1;
            return Ok((id, dev.fd.as_raw_fd()));
        }
        let (fd, drm) = (self.opener)(&path)?;
        let raw = fd.as_raw_fd();
        let id = self.next_id;
        self.next_id += 1;
        self.devices.insert(id, Device { fd, drm, refs: 1 });
        self.paths.insert(path, id);
        Ok((id, raw))
    }

    fn close_device(&mut self, id: i32) {
        let Some(mut dev) = self.devices.remove(&id) else { return };
        dev.refs -= 1;
        if dev.refs > 0 {
            self.devices.insert(id, dev);
            return;
        }
        self.paths.retain(|_, v| *v != id);
    }

    /// Takes the screen away from the compositor and asks it to release the seat.
    pub fn deactivate(&mut self) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        for dev in self.devices.values() {
            if dev.drm {
                // SAFETY: plain ioctl without arguments.
                unsafe { libc::ioctl(dev.fd.as_raw_fd(), DRM_IOCTL_DROP_MASTER, 0) };
            }
        }
        self.enabled = false;
        send_msg(&mut self.conn, SERVER_DISABLE_SEAT, &[], None)
    }

    /// Gives the screen back to the compositor.
    pub fn activate(&mut self) -> Result<()> {
        if self.enabled {
            return Ok(());
        }
        for dev in self.devices.values() {
            if dev.drm {
                // SAFETY: as above.
                unsafe { libc::ioctl(dev.fd.as_raw_fd(), DRM_IOCTL_SET_MASTER, 0) };
            }
        }
        self.enabled = true;
        send_msg(&mut self.conn, SERVER_ENABLE_SEAT, &[], None)
    }

    #[cfg(test)]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream as Pair;

    fn server() -> (SeatServer, UnixStream) {
        let (a, b) = Pair::pair().unwrap();
        a.set_nonblocking(false).unwrap();
        let opener = Box::new(|p: &Path| {
            let f = OpenOptions::new().read(true).write(true).open(p)?;
            Ok((f, p.starts_with("/dev/dri")))
        }) as Box<Opener>;
        (SeatServer { conn: a, devices: HashMap::new(), paths: HashMap::new(), next_id: 1, enabled: true, opener }, b)
    }

    fn client_msg(c: &mut UnixStream, op: u16, payload: &[u8]) {
        c.write_all(&op.to_ne_bytes()).unwrap();
        c.write_all(&(payload.len() as u16).to_ne_bytes()).unwrap();
        c.write_all(payload).unwrap();
    }

    fn client_read(c: &mut UnixStream) -> (u16, Vec<u8>) {
        let mut h = [0u8; 4];
        c.read_exact(&mut h).unwrap();
        let size = u16::from_ne_bytes([h[2], h[3]]) as usize;
        let mut p = vec![0u8; size];
        c.read_exact(&mut p).unwrap();
        (u16::from_ne_bytes([h[0], h[1]]), p)
    }

    #[test]
    fn answers_open_seat_and_ping() {
        let (mut s, mut c) = server();
        client_msg(&mut c, CLIENT_PING, &[]);
        assert!(matches!(s.dispatch().unwrap(), SeatEvent::Handled));
        assert_eq!(client_read(&mut c).0, SERVER_PONG);
    }

    #[test]
    fn hands_out_and_reclaims_devices() {
        let (mut s, mut c) = server();
        let mut p = (10u16).to_ne_bytes().to_vec();
        p.extend_from_slice(b"/dev/null\0");
        client_msg(&mut c, CLIENT_OPEN_DEVICE, &p);
        s.dispatch().unwrap();
        let (op, id) = client_read(&mut c);
        assert_eq!(op, SERVER_DEVICE_OPENED);
        let id = i32::from_ne_bytes(id[..4].try_into().unwrap());
        assert_eq!(s.devices[&id].refs, 1);
        // Same path again: same id, higher count.
        client_msg(&mut c, CLIENT_OPEN_DEVICE, &p);
        s.dispatch().unwrap();
        let (_, id2) = client_read(&mut c);
        assert_eq!(id, i32::from_ne_bytes(id2[..4].try_into().unwrap()));
        assert_eq!(s.devices[&id].refs, 2);
        client_msg(&mut c, CLIENT_CLOSE_DEVICE, &id.to_ne_bytes());
        s.dispatch().unwrap();
        assert_eq!(client_read(&mut c).0, SERVER_DEVICE_CLOSED);
        assert_eq!(s.devices[&id].refs, 1);
        client_msg(&mut c, CLIENT_CLOSE_DEVICE, &id.to_ne_bytes());
        s.dispatch().unwrap();
        assert!(s.devices.is_empty());
    }

    #[test]
    fn rejects_other_paths() {
        let (mut s, mut c) = server();
        let mut p = (8u16).to_ne_bytes().to_vec();
        p.extend_from_slice(b"/etc/shadow\0");
        client_msg(&mut c, CLIENT_OPEN_DEVICE, &p);
        s.dispatch().unwrap();
        assert_eq!(client_read(&mut c).0, SERVER_ERROR);
    }

    #[test]
    fn reports_vt_switches_and_acks() {
        let (mut s, mut c) = server();
        client_msg(&mut c, CLIENT_SWITCH_SESSION, &3i32.to_ne_bytes());
        match s.dispatch().unwrap() {
            SeatEvent::SwitchVt(3) => {}
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(client_read(&mut c).0, SERVER_SESSION_SWITCHED);
        client_msg(&mut c, CLIENT_DISABLE_SEAT, &[]);
        assert!(matches!(s.dispatch().unwrap(), SeatEvent::DisableAck));
        assert_eq!(client_read(&mut c).0, SERVER_SEAT_DISABLED);
    }

    #[test]
    fn deactivates_and_reactivates() {
        let (mut s, mut c) = server();
        assert!(s.is_enabled());
        s.deactivate().unwrap();
        assert!(!s.is_enabled());
        assert_eq!(client_read(&mut c).0, SERVER_DISABLE_SEAT);
        s.deactivate().unwrap(); // second time is a no-op
        s.activate().unwrap();
        assert_eq!(client_read(&mut c).0, SERVER_ENABLE_SEAT);
    }
}

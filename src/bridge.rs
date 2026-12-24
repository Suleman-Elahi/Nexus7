//! Clipboard bridge that runs inside Cage: watches the compositor's clipboard through the
//! wlr data-control protocol and relays text both ways over channels.
use anyhow::{Context, Result};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    os::unix::io::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::ObjectId,
    delegate_noop, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat::WlSeat},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

const TEXT_MIMES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
/// Offered alongside the text so that our own selection is never read back: the read would
/// wait for this very thread to answer it.
const OWN_MIME: &str = "application/x-nexus7-clipboard";
const MAX_CLIP: usize = 1 << 20;

#[derive(Default)]
struct State {
    offers: HashMap<ObjectId, Vec<String>>,
    selection: Option<ZwlrDataControlOfferV1>,
    text: String,
    source: Option<ZwlrDataControlSourceV1>,
}

impl State {
    fn discard(&mut self, offer: ZwlrDataControlOfferV1) {
        self.offers.remove(&offer.id());
        offer.destroy();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut State,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
    }
}
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore ZwlrDataControlManagerV1);

impl Dispatch<ZwlrDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut State,
        _: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                state.offers.insert(id.id(), Vec::new());
            }
            zwlr_data_control_device_v1::Event::Selection { id: Some(offer) } => {
                if let Some(old) = state.selection.replace(offer) {
                    state.discard(old);
                }
            }
            zwlr_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => state.discard(offer),
            _ => {}
        }
    }

    event_created_child!(State, ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for State {
    fn event(
        state: &mut State,
        offer: &ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.offers.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for State {
    fn event(
        state: &mut State,
        source: &ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { fd, .. } => {
                let text = state.text.clone();
                // A slow reader must not stall the bridge.
                std::thread::spawn(move || File::from(fd).write_all(text.as_bytes()));
            }
            // Someone else copied something; theirs wins.
            zwlr_data_control_source_v1::Event::Cancelled => {
                if state.source.as_ref() == Some(source) {
                    state.source = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

/// Reads one clipboard offer; the owner writes until end of file.
fn read_offer(conn: &Connection, offer: &ZwlrDataControlOfferV1, mime: &str) -> Option<String> {
    let mut fds = [0; 2];
    // SAFETY: plain pipe creation into our array.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: both descriptors are fresh and owned by nothing else.
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    offer.receive(mime.into(), w.as_fd());
    conn.flush().ok()?;
    drop(w);
    let mut file = File::from(r);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let left = deadline.checked_duration_since(Instant::now())?.as_millis() as i32;
        let mut poll = [libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        // SAFETY: one valid pollfd.
        if unsafe { libc::poll(poll.as_mut_ptr(), 1, left) } <= 0 {
            return None;
        }
        match file.read(&mut chunk) {
            Ok(0) => return String::from_utf8(buf).ok(),
            Ok(n) if buf.len() + n <= MAX_CLIP => buf.extend_from_slice(&chunk[..n]),
            _ => return None,
        }
    }
}

/// Moves clipboard text between the desktop and the GUI program until either side goes away.
pub fn run(desktop: Sender<String>, gui: Receiver<String>) -> Result<()> {
    let conn = Connection::connect_to_env().context("connecting to Cage")?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).context("listing wayland globals")?;
    let qh = queue.handle();
    let manager: ZwlrDataControlManagerV1 = globals
        .bind(&qh, 1..=2, ())
        .context("this Cage has no data-control protocol; the patched one from session/cage is needed")?;
    let seat: WlSeat = globals.bind(&qh, 1..=1, ()).context("Cage offers no seat")?;
    let device = manager.get_data_device(&seat, &qh, ());
    let mut state = State::default();

    loop {
        queue.dispatch_pending(&mut state)?;
        if let Some(offer) = state.selection.take() {
            let mimes = state.offers.get(&offer.id()).cloned().unwrap_or_default();
            let text_mime = TEXT_MIMES.iter().find(|t| mimes.iter().any(|m| m == *t));
            if !mimes.iter().any(|m| m == OWN_MIME)
                && let Some(mime) = text_mime
                && let Some(text) = read_offer(&conn, &offer, mime)
                && desktop.send(text).is_err()
            {
                return Ok(());
            }
            state.discard(offer);
        }
        loop {
            match gui.try_recv() {
                Ok(text) => {
                    state.text = text;
                    let source = manager.create_data_source(&qh, ());
                    for mime in TEXT_MIMES {
                        source.offer(mime.into());
                    }
                    source.offer(OWN_MIME.into());
                    device.set_selection(Some(&source));
                    // The replaced source is destroyed when it receives `cancelled`.
                    state.source = Some(source);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
            }
        }
        conn.flush()?;
        if let Some(guard) = queue.prepare_read() {
            let mut fds = [libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 }];
            // SAFETY: fds points at one valid pollfd.
            unsafe { libc::poll(fds.as_mut_ptr(), 1, 200) };
            if fds[0].revents != 0 {
                guard.read().context("reading from Cage")?;
            }
        }
    }
}

//! MURCI PATCH — drag-and-drop *into* the window, on Wayland.
//!
//! Upstream 0.30 has no `wl_data_device` in its Wayland backend at all, so a
//! file dragged out of a file manager is refused by the compositor and the
//! program is never told a drop was attempted: `HoveredFile`, `DroppedFile`
//! and `HoveredFileCancelled` are X11, Windows and macOS events only. This is
//! the missing half, and it is small because `sctk` — which winit already
//! depends on — implements the protocol; what was missing was the wiring.
//!
//! Only the receiving side. Being a drag *source* needs an icon surface to
//! draw the thing being carried into, which is a renderer's job rather than a
//! backend's, and nothing here asks for it.
//!
//! The other half — being a drag *source*, which is what makes a drag visible
//! outside the window it started in — is `source.rs`.
//!
//! `vendor/PATCH.md` is the record of what this changes and how to move it to
//! a new winit.

pub mod source;

use std::io::Read;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tracing::warn;

use sctk::data_device_manager::data_device::DataDeviceHandler;
use sctk::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use sctk::reexports::client::protocol::wl_data_device::WlDataDevice;
use sctk::reexports::client::protocol::wl_data_device_manager::DndAction;
use sctk::reexports::client::protocol::wl_surface::WlSurface;
use sctk::reexports::client::{Connection, QueueHandle};

use crate::dpi::{LogicalPosition, PhysicalPosition};
use crate::event::{takes_dropped_text, WindowEvent};
use crate::platform_impl::wayland::state::WinitState;
use crate::platform_impl::wayland::{make_wid, WindowId};

/// The one type a file manager offers a dragged file as. Everything else on a
/// drag — thumbnails, the source's own private types — is not a path and is
/// not what these three events are about.
const URI_LIST: &str = "text/uri-list";

/// What a drag started by `source::start_drag` may say it is, when the thing
/// being dragged means something only to the program dragging it — a tab, a
/// row, a shape. It is offered *beside* `text/uri-list`, so the same drag can
/// land on a file manager as a file and on another window of the program as
/// whatever it really is.
///
/// The path it carries is a hint and may be empty: what the drag *is* is
/// something only the program knows, and it already knows, because it is the
/// one that put it in the air. All that is wanted from the compositor is
/// which window the pointer is over and when it was let go of — which is
/// exactly what `enter`, `leave` and `drop` are.
const OURS: &str = "application/x-winit-drag";

/// What text is offered as, best first.
const TEXTS: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// How long the source is given to write the list down the pipe.
///
/// It is a handful of bytes and the source has already been asked for them, so
/// this is not a wait anybody sees; it is a ceiling on a badly behaved source,
/// because this read happens on the event loop's own thread and a source that
/// never writes would otherwise hang the window rather than its own.
const READ_BUDGET: Duration = Duration::from_millis(500);

/// A drag currently over one of our windows.
#[derive(Debug)]
pub struct DndState {
    /// The window it is over. The offer carries the surface, but `leave`
    /// arrives after the offer has been let go of, so the answer is kept here.
    pub window_id: WindowId,
    /// Whether `HoveredFile` was pushed for it. `HoveredFileCancelled` is only
    /// honest after one was, and a drag carrying something that is not a file
    /// never produced one.
    pub announced: bool,
    /// It carries text to be taken, offered as this, and is there.
    pub text: Option<(&'static str, PhysicalPosition<f64>)>,
}

impl DataDeviceHandler for WinitState {
    fn enter(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        data_device: &WlDataDevice,
        x: f64,
        y: f64,
        surface: &WlSurface,
    ) {
        // The top edge of a screen takes a drag of ours and is no window.
        if self.drag_tools.active.lock().unwrap().as_mut().is_some_and(|drag| drag.entered(surface)) {
            if let Some(offer) = drag_offer(data_device) {
                offer.accept_mime_type(offer.serial, Some(OURS.into()));
                offer.set_actions(DndAction::Move, DndAction::Move);
            }
            return;
        }
        let window_id = make_wid(surface);
        if !self.windows.get_mut().contains_key(&window_id) {
            return;
        }
        let Some(offer) = drag_offer(data_device) else {
            return;
        };

        // Say what we will take before anything else: in version 3 this
        // request *is* the answer — a drag never accepted is cancelled at the
        // source, and the file manager draws the "no" cursor over us for the
        // whole of the gesture.
        let mut wants = wanted(&offer);
        // A link is a list too, of what is no file, and text beside it.
        let mut paths = Vec::new();
        if let Some(mime) = wants.filter(|mime| !TEXTS.contains(mime)) {
            paths = read_paths(conn, &offer, mime);
            if paths.is_empty() {
                wants = wanted_text(&offer).or(wants);
            }
        }
        let Some(mime) = wants else {
            offer.accept_mime_type(offer.serial, None);
            return;
        };
        offer.accept_mime_type(offer.serial, Some(mime.into()));
        // A drag of the program's own is a move — the tab leaves the window it
        // came from — and anything else is a copy of a file.
        let action = match mime == OURS {
            true => DndAction::Move,
            false => DndAction::Copy,
        };
        offer.set_actions(action, action);

        // And read it now rather than at the drop, because `HoveredFile`
        // carries the path: the protocol allows the destination to fetch the
        // data during the drag for exactly this, so that a program can say
        // what it is about to receive while the pointer is still choosing.
        let text = TEXTS.contains(&mime).then(|| (mime, self.place_in(window_id, x, y)));
        if let Some((_, at)) = text {
            self.events_sink.push_window_event(WindowEvent::HoveredText(at), window_id);
        }
        let announced = !paths.is_empty() || text.is_some();
        for path in paths {
            self.events_sink.push_window_event(WindowEvent::HoveredFile(path), window_id);
        }
        self.dnd = Some(DndState { window_id, announced, text });
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if let Some(drag) = self.drag_tools.active.lock().unwrap().as_mut() {
            drag.left();
        }
        // Taken, not read: a drag that left is over as far as this window is
        // concerned, and the drop that follows a `leave` is somebody else's.
        let Some(dnd) = self.dnd.take() else {
            return;
        };
        if dnd.announced {
            self.events_sink.push_window_event(WindowEvent::HoveredFileCancelled, dnd.window_id);
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        // Only text says where it is: `HoveredFile` has no place for it.
        let Some(window_id) = self.dnd.as_ref().filter(|dnd| dnd.text.is_some()).map(|dnd| dnd.window_id) else {
            return;
        };
        let at = self.place_in(window_id, x, y);
        if let Some((_, was)) = self.dnd.as_mut().and_then(|dnd| dnd.text.as_mut()) {
            *was = at;
        }
        self.events_sink.push_window_event(WindowEvent::HoveredText(at), window_id);
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        // The clipboard, which is not winit's: it has no clipboard API at all,
        // and the programs built on it reach for one of their own.
    }

    fn drop_performed(&mut self, conn: &Connection, _: &QueueHandle<Self>, data_device: &WlDataDevice) {
        if self.drag_tools.active.lock().unwrap().as_ref().is_some_and(|drag| drag.dropped()) {
            if let Some(offer) = drag_offer(data_device) {
                offer.finish();
                offer.destroy();
            }
            return;
        }
        // `leave` does not arrive for a drop, so this is where the drag ends.
        let Some(dnd) = self.dnd.take() else {
            return;
        };
        let Some(offer) = drag_offer(data_device) else {
            return;
        };

        if let Some((mime, at)) = dnd.text {
            let text = String::from_utf8_lossy(&read_offered(conn, &offer, mime)).into_owned();
            let event = match text.is_empty() {
                true => WindowEvent::HoveredFileCancelled,
                false => WindowEvent::DroppedText(text, at),
            };
            self.events_sink.push_window_event(event, dnd.window_id);
            offer.finish();
            offer.destroy();
            return;
        }

        // Read again rather than keeping what `enter` read: a drag can be
        // dragged over one window, out, and back over another, and the offer
        // is what the source is offering *now*.
        let paths = wanted(&offer).map(|mime| read_paths(conn, &offer, mime)).unwrap_or_default();
        if paths.is_empty() && dnd.announced {
            // Something was promised and nothing came. Take the hint back, or
            // the program is left drawing a drop target for a drop that
            // already happened.
            self.events_sink.push_window_event(WindowEvent::HoveredFileCancelled, dnd.window_id);
        }
        for path in paths {
            self.events_sink.push_window_event(WindowEvent::DroppedFile(path), dnd.window_id);
        }

        // Tell the source it worked — without this a version 3 source waits
        // for an answer that never comes, and a file manager can sit there
        // with the drag still apparently in progress.
        offer.finish();
        offer.destroy();
    }
}

impl WinitState {
    /// A place on a surface, in the pixels of its window.
    fn place_in(&mut self, window_id: WindowId, x: f64, y: f64) -> PhysicalPosition<f64> {
        let scale = self.windows.get_mut().get(&window_id).map_or(1.0, |window| window.lock().unwrap().scale_factor());
        LogicalPosition::new(x, y).to_physical(scale)
    }
}

impl DataOfferHandler for WinitState {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        offer: &mut DragOffer,
        actions: DndAction,
    ) {
        // Copy where the source will allow it, which is what opening a file
        // is: nothing here ever moves or links the thing that was dragged.
        let action = match actions.contains(DndAction::Copy) {
            true => DndAction::Copy,
            false => DndAction::empty(),
        };
        offer.set_actions(action, action);
    }

    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
        // Nothing to choose between: `source_actions` asked for copy or for
        // nothing, so whichever of those the compositor settled on is the one
        // already being acted on.
    }
}

/// Which of the types on offer we would take, best first. The program's own
/// beats a file, so a tab dragged between two of its windows arrives as the
/// tab it is rather than as the file it happens to be showing.
fn wanted(offer: &DragOffer) -> Option<&'static str> {
    offer.with_mime_types(|types| {
        [OURS, URI_LIST].into_iter().find(|ours| types.iter().any(|mime| mime == ours))
    })
    .or_else(|| wanted_text(offer))
}

/// What the text on offer is offered as, where text is taken.
fn wanted_text(offer: &DragOffer) -> Option<&'static str> {
    if !takes_dropped_text() {
        return None;
    }
    offer.with_mime_types(|types| TEXTS.into_iter().find(|text| types.iter().any(|mime| mime == text)))
}

/// The paths a drag is carrying, as far as anybody outside the program can
/// tell. A drag of the program's own answers with one empty path — there is
/// one thing in the air and only the program knows what it is, and the events
/// exist here to say *where* it is, not what.
fn read_paths(conn: &Connection, offer: &DragOffer, mime: &str) -> Vec<PathBuf> {
    match mime == OURS {
        true => vec![PathBuf::new()],
        false => parse_uri_list(&read_offered(conn, offer, URI_LIST)),
    }
}

/// The drag currently on a device, if there is one.
fn drag_offer(data_device: &WlDataDevice) -> Option<DragOffer> {
    use sctk::data_device_manager::data_device::DataDeviceData;
    use sctk::reexports::client::Proxy;

    data_device.data::<DataDeviceData>()?.drag_offer()
}

/// Ask for what is offered as this, and wait for it. Nothing when it does not come.
fn read_offered(conn: &Connection, offer: &DragOffer, mime: &str) -> Vec<u8> {
    let mut pipe = match offer.receive(mime.into()) {
        Ok(pipe) => pipe,
        Err(err) => {
            warn!("failed to ask for what is dragged: {err}");
            return Vec::new();
        },
    };
    // The request is still in our buffer until this: the source is not asked
    // for anything until the connection is flushed, so without it the read
    // below waits out its whole budget for data nobody has been asked for.
    if let Err(err) = conn.flush() {
        warn!("failed to flush the drag request: {err}");
        return Vec::new();
    }

    let deadline = Instant::now() + READ_BUDGET;
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            warn!("the drag source did not send it within {READ_BUDGET:?}");
            return Vec::new();
        };
        // Waited for rather than read straight away: a read on a pipe nobody
        // has written to yet blocks, and this is the event loop's thread — the
        // one drawing the window the drag is over. `poll` says "there is
        // something, or the budget is spent", and only then is the read one
        // that cannot wait.
        if !readable(pipe.as_fd(), left) {
            continue;
        }
        match pipe.read(&mut chunk) {
            // End of the pipe: the source has said everything it has to say.
            Ok(0) => break,
            Ok(read) => data.extend_from_slice(&chunk[..read]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                warn!("failed to read what is dragged: {err}");
                return Vec::new();
            },
        }
    }
    data
}

/// Whether the pipe has something on it, waiting at most `budget` for it.
/// `false` means the budget is spent, or the wait itself failed.
fn readable(fd: std::os::fd::BorrowedFd<'_>, budget: Duration) -> bool {
    use std::os::fd::AsRawFd;

    let mut poll = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let timeout = budget.as_millis().min(i32::MAX as u128) as libc::c_int;
    // SAFETY: one descriptor we own for the length of the call, and a timeout.
    let ready = unsafe { libc::poll(&mut poll, 1, timeout) };
    // A negative answer is `EINTR` as often as it is anything else, and the
    // deadline in the caller is what stops it going round forever either way.
    ready > 0
}

/// `text/uri-list` to the paths in it, a link not being one: percent-decoded, `file://` only, and
/// each of them a path that exists — the same reading the X11 backend gives
/// the same bytes, so a drop means the same thing on both. As they are written:
/// this is the thread that draws, and the disk they are on may never answer.
fn parse_uri_list(data: &[u8]) -> Vec<PathBuf> {
    let Ok(decoded) = percent_encoding::percent_decode(data).decode_utf8() else {
        warn!("the dragged files are not valid UTF-8");
        return Vec::new();
    };
    decoded
        .lines()
        // A URI list may be commented, and a comment is not a file.
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|uri| {
            let path = uri.strip_prefix("file://")?;
            // `file://host/path` names a file on another machine. The X11
            // backend refuses those too.
            if !path.starts_with('/') {
                warn!("ignoring a dragged file on another host: {uri}");
                return None;
            }
            Some(PathBuf::from(path))
        })
        .collect()
}

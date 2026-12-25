//! MURCI PATCH — drag-and-drop *out of* the window, on Wayland.
//!
//! The other half of `mod.rs`. Upstream has neither, and this one is the half
//! that cannot be worked around at all: on X11 a program can draw the thing
//! being dragged in a window of its own and put that window under the pointer,
//! because X11 tells a client where its windows are and lets it place one
//! anywhere. Wayland does neither, by design. What it offers instead is this:
//! you hand the compositor a surface with the picture in it, and the
//! compositor draws it under the cursor and moves it, over any window of
//! anybody's — which is the only way a drag can be visible outside the window
//! it started in.
//!
//! It is also what carries the drop to another of *our* windows: a second
//! window of this process gets no pointer events at all while the pointer is
//! grabbed by the first, so `wl_data_device.enter` is the only thing that ever
//! says "the pointer is over this one now".
//!
//! ## The shape of the API
//!
//! `start_drag` is a free function rather than a method on `Window`, and that
//! is deliberate: the surface a drag starts from **must** be the one the
//! implicit pointer grab is on, or the compositor kills the client for a
//! protocol error. Winit knows which that is — it is tracking the pointer —
//! and a caller holding a `Window` does not. So the caller says what it is
//! dragging and what it looks like, and the backend answers the rest.
//!
//! It reaches the backend through a thread local, set up when the Wayland
//! backend is. Everything in it is an owned handle — a `Connection`, a
//! `QueueHandle`, `Arc`s — so nothing here borrows `WinitState`, which the
//! event loop has borrowed mutably whenever a caller could be running.

use std::io::Write;
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ahash::AHashMap;
use tracing::warn;

use sctk::compositor::CompositorState;
use sctk::data_device_manager::data_device::DataDevice;
use sctk::data_device_manager::data_source::{DataSourceHandler, DragSource};
use sctk::data_device_manager::{DataDeviceManagerState, WritePipe};
use sctk::reexports::client::backend::ObjectId;
use sctk::reexports::client::protocol::wl_data_device_manager::DndAction;
use sctk::reexports::client::protocol::wl_data_source::WlDataSource;
use sctk::reexports::client::protocol::wl_shm;
use sctk::reexports::client::protocol::wl_surface::WlSurface;
use sctk::reexports::client::{Connection, Proxy, QueueHandle};
use sctk::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use sctk::shell::WaylandSurface;
use sctk::shm::slot::{Buffer, SlotPool};

use crate::platform_impl::wayland::output::MonitorHandle;
use crate::platform_impl::wayland::state::WinitState;

/// How long a target is given to read what it asked for. The same reasoning as
/// the read in `mod.rs`: this runs on the event loop's own thread, so a target
/// that asks and then does not read must lose its data rather than stop the
/// window it is dragging over.
const WRITE_BUDGET: Duration = Duration::from_millis(500);

/// One mime type and the bytes to answer it with. Handed over up front rather
/// than fetched when the target asks, because the asking arrives on the event
/// loop's thread and there is nowhere there to call back into a program that
/// is in the middle of a frame.
#[derive(Debug, Clone)]
pub struct DragData {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// The picture the compositor draws under the cursor: premultiplied ARGB,
/// little-endian — which is byte order B, G, R, A — `width * 4` to the row.
///
/// `scale` is the buffer's scale factor, so a picture rendered for a 2x screen
/// says 2 and comes out the right size rather than twice it. `hotspot` is
/// where the pointer is inside the picture, in those same **pixels**: the
/// point the drag was grabbed at, so the thing stays under the pointer exactly
/// where it was picked up. Pixels rather than the surface-local units the
/// protocol asks for, because a caller has the picture and not the surface —
/// dividing by the scale is this side's job, and getting it wrong is a drag
/// icon that sits a little away from the pointer.
#[derive(Debug, Clone)]
pub struct DragIcon {
    pub argb: Vec<u8>,
    pub width: i32,
    pub height: i32,
    pub scale: i32,
    pub hotspot: (i32, i32),
}

/// What a caller keeps hold of while a drag it started is in the air.
///
/// Polled rather than delivered as an event: winit has no vocabulary for a
/// drag *source*, on any backend, and inventing window events for it would put
/// variants in a public enum that every program matching on it has to know
/// about. Two atomics read once a frame cost nothing.
#[derive(Debug, Clone)]
pub struct DragHandle(Arc<DragStatus>);

impl DragHandle {
    /// Whether the drag is over — dropped somewhere, or let go of over
    /// nothing. Until this is true the compositor has the pointer and the
    /// program will see no pointer events at all.
    pub fn finished(&self) -> bool {
        self.0.finished.load(Ordering::Acquire)
    }

    /// Whether it landed on a target that took it. False for a drag let go of
    /// over the desktop, or over a window that would not have it — which is
    /// the difference between "moved" and "put back".
    pub fn accepted(&self) -> bool {
        self.0.accepted.load(Ordering::Acquire)
    }

    /// Whether it was let go of against the top edge of a screen. Only ever
    /// true of a drag started with `top_edge`, where there is a layer shell.
    pub fn at_top(&self) -> bool {
        self.0.at_top.load(Ordering::Acquire)
    }
}

#[derive(Debug, Default)]
pub struct DragStatus {
    finished: AtomicBool,
    accepted: AtomicBool,
    at_top: AtomicBool,
}

/// Where the implicit pointer grab is: a drag may only start from the surface
/// the button went down on, with the serial of that press.
#[derive(Debug, Clone)]
pub struct Grab {
    pub seat: ObjectId,
    pub surface: WlSurface,
    pub serial: u32,
}

/// The drag this process currently has in the air. One, because one pointer
/// carries one thing.
#[derive(Debug)]
pub struct ActiveDrag {
    source: DragSource,
    data: Vec<DragData>,
    icon: Option<WlSurface>,
    /// Kept alive for as long as the compositor may be reading it: a buffer
    /// dropped while it is on screen is a picture that stops being there.
    _buffer: Option<Buffer>,
    /// The top edge of each screen, for as long as the drag lasts.
    edges: Vec<Edge>,
    over_edge: bool,
    status: Arc<DragStatus>,
}

/// An invisible strip along the top of a screen. The compositor tells nobody
/// where a drag is, only which surface it is over, so the edge has to be one.
#[derive(Debug)]
struct Edge {
    layer: LayerSurface,
    buffer: Option<Buffer>,
}

/// As thin as a pointer pushed against the edge still lands on: it covers what
/// is under it, the tabs of a maximized window included.
const EDGE_HEIGHT: u32 = 2;

fn top_edges(tools: &DragTools) -> Vec<Edge> {
    let Some(shell) = tools.layer_shell.as_ref() else {
        return Vec::new();
    };
    let monitors = tools.monitors.lock().unwrap();
    monitors
        .iter()
        .map(|monitor| {
            let layer = shell.create_layer_surface(
                &tools.queue_handle,
                tools.compositor.create_surface(&tools.queue_handle),
                Layer::Overlay,
                Some("drop-edge"),
                Some(&monitor.proxy),
            );
            layer.set_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
            layer.set_size(0, EDGE_HEIGHT);
            // Over a panel at the top rather than under it.
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            // Without a buffer, which may only come once it is configured.
            layer.commit();
            Edge { layer, buffer: None }
        })
        .collect()
}

/// Everything a drag needs, owned, so that starting one borrows nothing.
#[derive(Clone)]
pub struct DragTools {
    pub connection: Connection,
    pub queue_handle: QueueHandle<WinitState>,
    pub compositor: Arc<CompositorState>,
    pub manager: Option<Arc<DataDeviceManagerState>>,
    pub icon_pool: Arc<Mutex<SlotPool>>,
    pub devices: Arc<Mutex<AHashMap<ObjectId, Arc<DataDevice>>>>,
    pub grab: Arc<Mutex<Option<Grab>>>,
    pub active: Arc<Mutex<Option<ActiveDrag>>>,
    pub layer_shell: Option<Arc<LayerShell>>,
    pub monitors: Arc<Mutex<Vec<MonitorHandle>>>,
}

thread_local! {
    /// Set when the Wayland backend starts and read by `start_drag`. A thread
    /// local rather than a global because everything in it is a Wayland proxy,
    /// which belongs to the thread the event loop runs on — and that is the
    /// thread a caller is on too, since it is called from inside the event
    /// loop's own callback.
    static TOOLS: std::cell::RefCell<Option<DragTools>> = const { std::cell::RefCell::new(None) };
}

/// Remember the tools for `start_drag`. Called once, when the backend is built.
pub fn install(tools: DragTools) {
    TOOLS.with_borrow_mut(|slot| *slot = Some(tools));
}

/// Start dragging something out of the window the pointer is holding down in.
///
/// `data` is what the drop will carry, best type first. `icon` is what the
/// compositor draws under the cursor; without one the drag is invisible, which
/// is legal and is what upstream would do if it did this at all.
///
/// `top_edge` asks for [`DragHandle::at_top`]. A drag with it is not offered to
/// whatever is at the very top of a screen.
///
/// `None` when there is nothing to start from: not Wayland, no button down, no
/// data device (a compositor without `wl_data_device_manager`), or a drag
/// already in the air.
pub fn start_drag(data: Vec<DragData>, icon: Option<DragIcon>, top_edge: bool) -> Option<DragHandle> {
    TOOLS.with_borrow(|tools| {
        let tools = tools.as_ref()?;
        if tools.active.lock().unwrap().is_some() {
            return None;
        }
        let grab = tools.grab.lock().unwrap().clone()?;
        let device = tools.devices.lock().unwrap().get(&grab.seat).cloned()?;
        if data.is_empty() {
            return None;
        }

        let source = tools.manager.as_ref()?.create_drag_and_drop_source(
            &tools.queue_handle,
            data.iter().map(|entry| entry.mime_type.as_str()),
            // Both, and let the target choose. A tab dropped on another of our
            // windows is a move — it leaves the one it came from — and the
            // same tab dropped on a file manager is a copy of the file.
            DndAction::Copy | DndAction::Move,
        );

        let (surface, buffer) = match icon {
            Some(icon) => match icon_surface(tools, &icon) {
                Some((surface, buffer)) => (Some(surface), Some(buffer)),
                None => (None, None),
            },
            None => (None, None),
        };

        source.start_drag(&device, &grab.surface, surface.as_ref(), grab.serial);
        // The picture only exists once it is committed, and it may only be
        // committed after `start_drag` has given the surface its role.
        if let Some(surface) = surface.as_ref() {
            surface.commit();
        }

        let status = Arc::new(DragStatus::default());
        *tools.active.lock().unwrap() = Some(ActiveDrag {
            source,
            data,
            icon: surface,
            _buffer: buffer,
            edges: if top_edge { top_edges(tools) } else { Vec::new() },
            over_edge: false,
            status: status.clone(),
        });
        // Out of our buffer and on its way, so the drag begins now rather than
        // whenever the next frame happens to flush.
        let _ = tools.connection.flush();
        Some(DragHandle(status))
    })
}

/// The surface the compositor will draw the picture in.
fn icon_surface(tools: &DragTools, icon: &DragIcon) -> Option<(WlSurface, Buffer)> {
    if icon.width <= 0 || icon.height <= 0 {
        return None;
    }
    let stride = icon.width.checked_mul(4)?;
    let wanted = (stride as usize).checked_mul(icon.height as usize)?;
    if icon.argb.len() < wanted {
        warn!("the drag icon is smaller than the size it says it is");
        return None;
    }

    let mut pool = tools.icon_pool.lock().unwrap();
    let (buffer, canvas) = pool
        .create_buffer(icon.width, icon.height, stride, wl_shm::Format::Argb8888)
        .inspect_err(|err| warn!("no buffer for the drag icon: {err}"))
        .ok()?;
    canvas[..wanted].copy_from_slice(&icon.argb[..wanted]);

    let surface = tools.compositor.create_surface(&tools.queue_handle);
    // The picture is rendered at the screen's scale, so the surface has to say
    // so or the compositor would take it for a low-resolution one and blow it
    // up to twice the size.
    surface.set_buffer_scale(icon.scale.max(1));
    // Nothing in an icon is clickable — it is under the pointer, and a pointer
    // that could land on it could never land on anything else.
    if let Ok(region) = sctk::compositor::Region::new(&*tools.compositor) {
        surface.set_input_region(Some(region.wl_region()));
    }
    if buffer.attach_to(&surface).is_err() {
        warn!("the drag icon's buffer could not be attached");
        surface.destroy();
        return None;
    }
    // Where the pointer is inside the picture, moved so that point lands on
    // the cursor. Version 5 forbids saying it in `attach`, which is why
    // `attach_to` above passes nothing and this says it separately.
    //
    // In *surface-local* coordinates — the desktop's units, which is the
    // buffer divided by its scale — while the hotspot arrives in the picture's
    // pixels. On a 1x display they are the same number, which is exactly why
    // this is the kind of mistake that survives being tried.
    let scale = icon.scale.max(1);
    let (x, y) = icon.hotspot;
    if surface.version() >= 5 {
        surface.offset(-(x / scale), -(y / scale));
    }
    surface.damage_buffer(0, 0, icon.width, icon.height);
    Some((surface, buffer))
}

/// Answering the target, and clearing up after the drag either way.
impl DataSourceHandler for WinitState {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
        // Feedback only — what the target will take is its own business, and
        // `dnd_finished` is what says whether it took it.
    }

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        mime_type: String,
        pipe: WritePipe,
    ) {
        let active = self.drag_tools.active.lock().unwrap();
        let Some(active) = active.as_ref().filter(|active| active.source.inner() == source) else {
            return;
        };
        let Some(entry) = active.data.iter().find(|entry| entry.mime_type == mime_type) else {
            return;
        };
        write_all(pipe, &entry.bytes);
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        // Nobody would have it — let go of over the desktop, or over a window
        // that wants none of what we offered. The drag is over and nothing
        // moved.
        self.finish_drag(source, false);
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {
        // Let go of over a target. Not the end: the target may still be
        // reading, and `dnd_finished` is what says it is done. Tearing down
        // here would take the data away mid-read.
    }

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        self.finish_drag(source, true);
    }

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {
        // Which of copy and move the compositor settled on. Nothing here acts
        // on it: what a drop *means* is the program's, and it knows what it
        // put in the air.
    }
}

impl LayerShellHandler for WinitState {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(active) = self.drag_tools.active.lock().unwrap().as_mut() {
            active.edges.retain(|edge| edge.layer != *layer);
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let mut active = self.drag_tools.active.lock().unwrap();
        let edge = active.as_mut().and_then(|active| active.edges.iter_mut().find(|edge| edge.layer == *layer));
        let (Some(edge), Ok(width)) = (edge, i32::try_from(configure.new_size.0)) else {
            return;
        };
        if width == 0 {
            return;
        }
        let height = EDGE_HEIGHT as i32;
        let mut pool = self.drag_tools.icon_pool.lock().unwrap();
        let (buffer, canvas) = match pool.create_buffer(width, height, width * 4, wl_shm::Format::Argb8888) {
            Ok(made) => made,
            Err(err) => {
                warn!("no buffer for the edge of the screen: {err}");
                return;
            },
        };
        canvas.fill(0);
        if let Err(err) = buffer.attach_to(layer.wl_surface()) {
            warn!("the edge of the screen could not be mapped: {err}");
            return;
        }
        layer.wl_surface().damage_buffer(0, 0, width, height);
        layer.commit();
        edge.buffer = Some(buffer);
    }
}

impl ActiveDrag {
    /// The pointer came over a surface: is it the top edge of a screen?
    pub fn entered(&mut self, surface: &WlSurface) -> bool {
        self.over_edge = self.edges.iter().any(|edge| edge.layer.wl_surface() == surface);
        self.over_edge
    }

    pub fn left(&mut self) {
        self.over_edge = false;
    }

    /// Let go of. Said before the drag finishes, so whoever sees that sees this.
    pub fn dropped(&self) -> bool {
        self.status.at_top.store(self.over_edge, Ordering::Release);
        self.over_edge
    }
}

impl WinitState {
    /// The drag is over, however it ended: say so, and give back the source
    /// and the surface the picture was in.
    fn finish_drag(&mut self, source: &WlDataSource, accepted: bool) {
        let mut active = self.drag_tools.active.lock().unwrap();
        if active.as_ref().is_none_or(|active| active.source.inner() != source) {
            return;
        }
        let Some(active) = active.take() else {
            return;
        };
        active.status.accepted.store(accepted, Ordering::Release);
        // Written last, so a caller that sees `finished` sees the answer too.
        active.status.finished.store(true, Ordering::Release);
        if let Some(icon) = active.icon {
            icon.destroy();
        }
        active.source.inner().destroy();
    }
}

/// Write the whole answer down the pipe, waiting for room and giving up rather
/// than blocking the event loop on a target that asked and went away.
fn write_all(mut pipe: WritePipe, mut bytes: &[u8]) {
    let deadline = Instant::now() + WRITE_BUDGET;
    while !bytes.is_empty() {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            warn!("the drop target did not read what it asked for within {WRITE_BUDGET:?}");
            return;
        };
        if !writable(pipe.as_fd(), left) {
            continue;
        }
        match pipe.write(bytes) {
            Ok(0) => return,
            Ok(written) => bytes = &bytes[written..],
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                warn!("failed to hand over the dragged data: {err}");
                return;
            },
        }
    }
    // And the end of it, which is how the target knows there is no more:
    // dropping the pipe closes the descriptor.
}

/// Whether the pipe has room, waiting at most `budget`. A pipe nobody is
/// reading fills up, and a write into a full one blocks the thread the window
/// is drawn on.
fn writable(fd: std::os::fd::BorrowedFd<'_>, budget: Duration) -> bool {
    use std::os::fd::AsRawFd;

    let mut poll = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
    let timeout = budget.as_millis().min(i32::MAX as u128) as libc::c_int;
    // SAFETY: one descriptor we own for the length of the call, and a timeout.
    let ready = unsafe { libc::poll(&mut poll, 1, timeout) };
    ready > 0
}

use smithay_client_toolkit::data_device_manager::data_device::DataDeviceHandler;
use smithay_client_toolkit::data_device_manager::data_offer::DataOfferHandler;
use smithay_client_toolkit::data_device_manager::data_source::DataSourceHandler;
use smithay_client_toolkit::data_device_manager::WritePipe;
use smithay_client_toolkit::reexports::client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::Proxy;

use crate::wayland::pointer::PointerUserData;
use crate::wayland::SurfaceUserData;

use super::copy_and_paste::write_selection_to_pipe;
use super::drag_and_drop::{DragAndDropSession, WindowAndPipe};
use super::state::WaylandState;

pub(super) const TEXT_MIME_TYPE: &str = "text/plain;charset=utf-8";
pub(super) const PLAIN_TEXT_MIME_TYPE: &str = "text/plain";
pub(super) const TEXT_MIME_TYPES: [&str; 2] = [TEXT_MIME_TYPE, PLAIN_TEXT_MIME_TYPE];
pub(super) const URI_MIME_TYPE: &str = "text/uri-list";

/// Returns true if `mime` is a plain text MIME type that we can interpret as UTF-8.
///
/// Many Wayland clients (for example opencode's native clipboard) only advertise
/// `text/plain`, without an explicit charset. Treat a missing charset as UTF-8,
/// and accept `charset=utf-8` case-insensitively.
pub(super) fn is_text_mime_type(mime: &str) -> bool {
    let mut parts = mime.split(';');
    if !parts
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case("text/plain")
    {
        return false;
    }

    parts.all(|param| match param.split_once('=') {
        Some((key, value)) if key.trim().eq_ignore_ascii_case("charset") => {
            let value = value.trim().trim_matches('"');
            value.eq_ignore_ascii_case("utf-8") || value.eq_ignore_ascii_case("utf8")
        }
        _ => true,
    })
}

/// Picks the best UTF-8 plain text MIME type from an offer's advertised types.
/// Prefers an explicit charset over a bare `text/plain`.
pub(super) fn pick_text_mime_type(mime_types: &[String]) -> Option<String> {
    let is_explicit = |mime: &str| mime.contains(';');
    mime_types
        .iter()
        .filter(|mime| is_text_mime_type(mime))
        .max_by_key(|mime| is_explicit(mime))
        .cloned()
}

impl DataDeviceHandler for WaylandState {
    fn enter(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        data_device: &WlDataDevice,
        _x: f64,
        _y: f64,
        _surface: &WlSurface,
    ) {
        let data = match self.data_device {
            Some(ref dv) if dv.inner() == data_device => dv.data(),
            _ => {
                log::warn!("No existing device manager for {:?}", data_device);
                return;
            }
        };

        let drag_offer = data.drag_offer().unwrap();

        log::trace!("Data offer entered: {:?}", drag_offer);

        // Skip the event if not for a top-level surface (no associated top-level user data)
        let window_id = match SurfaceUserData::try_from_wl(&drag_offer.surface) {
            Some(userdata) => userdata.window_id,
            None => return,
        };

        drag_offer.with_mime_types(|mime_types| {
            log::trace!("Data offer mime_types: {:?}", mime_types);

            if let Some(mime) = mime_types.iter().find(|s| *s == URI_MIME_TYPE) {
                drag_offer.accept_mime_type(*self.last_serial.borrow(), Some(mime.clone()));
            }
        });

        drag_offer.set_actions(DndAction::None | DndAction::Copy, DndAction::None);

        let pointer = self.pointer.as_mut().unwrap();
        let mut pstate = pointer
            .pointer()
            .data::<PointerUserData>()
            .unwrap()
            .state
            .lock()
            .unwrap();

        pstate.drag_and_drop_session = Some(DragAndDropSession {
            window_id,
            drag_offer,
        });
        log::trace!("DnD: session started for window_id={}", window_id);
    }

    fn leave(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _data_device: &WlDataDevice,
    ) {
        let pointer = self.pointer.as_mut().unwrap();
        let mut pstate = pointer
            .pointer()
            .data::<PointerUserData>()
            .unwrap()
            .state
            .lock()
            .unwrap();
        if let Some(session) = pstate.drag_and_drop_session.take() {
            session.drag_offer.destroy();
            log::trace!("DnD: session ended for window_id={}", session.window_id);
        }
    }

    fn motion(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _data_device: &WlDataDevice,
        _x: f64,
        _y: f64,
    ) {
    }

    fn selection(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        data_device: &WlDataDevice,
    ) {
        let offer = match self.data_device {
            Some(ref dv) if dv.inner() == data_device => dv.data().selection_offer(),
            _ => {
                return;
            }
        };
        let mut copy_paste_offer = self.copy_paste_offer.lock().unwrap();
        match offer {
            Some(offer)
                if offer.with_mime_types(|mime_types| {
                    mime_types.iter().any(|s| is_text_mime_type(s))
                }) =>
            {
                // The compositor sends the selection event once per client.
                // ref: https://github.com/wezterm/wezterm/issues/6685
                copy_paste_offer.confirm_selection(offer);
            }
            _ => {
                // The selection was cleared or contains no text we can read.
                // Drop the previous offer so that we don't paste stale data.
                copy_paste_offer.clear_selection();
            }
        }
    }

    fn drop_performed(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _data_device: &WlDataDevice,
    ) {
        let pointer = self.pointer.as_mut().unwrap();
        let mut pstate = pointer
            .pointer()
            .data::<PointerUserData>()
            .unwrap()
            .state
            .lock()
            .unwrap();
        let Some(mut dnd_session) = pstate.drag_and_drop_session.take() else {
            log::warn!("DnD: in drop_performed but no session active");
            return;
        };
        if let Some(WindowAndPipe { window_id, read }) = dnd_session.create_pipe_for_drop() {
            std::thread::spawn(move || {
                if let Some(paths) = DragAndDropSession::read_paths_from_pipe(read) {
                    DragAndDropSession::dispatch_dropped_files(window_id, paths);
                }
            });
        }
    }
}

impl DataOfferHandler for WaylandState {
    // Ignore drag and drop events
    fn source_actions(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _offer: &mut smithay_client_toolkit::data_device_manager::data_offer::DragOffer,
        _actions: wayland_client::protocol::wl_data_device_manager::DndAction,
    ) {
    }

    fn selected_action(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _offer: &mut smithay_client_toolkit::data_device_manager::data_offer::DragOffer,
        _actions: wayland_client::protocol::wl_data_device_manager::DndAction,
    ) {
    }
}

// We seem to ignore all events other than sending_request and cancelled
impl DataSourceHandler for WaylandState {
    fn accept_mime(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _source: &wayland_client::protocol::wl_data_source::WlDataSource,
        _mime: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        source: &wayland_client::protocol::wl_data_source::WlDataSource,
        mime: String,
        fd: WritePipe,
    ) {
        if !is_text_mime_type(&mime) {
            return;
        }

        if let Some((cp_source, data)) = &self.copy_paste_source {
            if cp_source.inner() != source {
                return;
            }
            write_selection_to_pipe(fd, data);
        }
    }

    fn cancelled(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        source: &wayland_client::protocol::wl_data_source::WlDataSource,
    ) {
        self.copy_paste_source.take();
        source.destroy();
    }

    fn dnd_dropped(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _source: &wayland_client::protocol::wl_data_source::WlDataSource,
    ) {
    }

    fn dnd_finished(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _source: &wayland_client::protocol::wl_data_source::WlDataSource,
    ) {
    }

    fn action(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _source: &wayland_client::protocol::wl_data_source::WlDataSource,
        _action: wayland_client::protocol::wl_data_device_manager::DndAction,
    ) {
    }
}

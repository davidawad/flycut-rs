//! Wayland data-control clipboard ownership and text capture.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, OwnedFd},
    sync::mpsc::{self, SyncSender},
    thread,
};

use wayland_client::{
    globals::{registry_queue_init, GlobalList},
    protocol::{
        wl_registry::WlRegistry,
        wl_seat::{Event as SeatEvent, WlSeat},
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};

use crate::wayland_loop::{self, Mailbox};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::ExtDataControlSourceV1,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
};

const TEXT_MIME_TYPES: [&str; 6] = [
    "text/plain;charset=utf-8",
    "text/plain; charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "TEXT",
    "STRING",
];
const IMAGE_MIME_TYPES: [&str; 13] = [
    "image/png",
    "image/jpeg",
    "image/tiff",
    "image/bmp",
    "image/gif",
    "image/webp",
    "image/heic",
    "image/heif",
    "image/avif",
    "image/jxl",
    "image/x-icon",
    "image/vnd.microsoft.icon",
    "image/svg+xml",
];
const PASSWORD_HINT_MIME: &str = "application/x-kde-passwordmanagerhint";

/// A clipboard selection received from a Wayland data-control offer.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ClipboardEvent {
    /// A new non-empty text selection, safe to capture into history.
    NewText(String),
    /// A new encoded image selection and the MIME type used to request it.
    NewImage {
        /// MIME type advertised by the clipboard owner.
        mime: String,
        /// Encoded image payload from the clipboard owner.
        bytes: Vec<u8>,
    },
    /// An opaque non-text clipboard representation, such as a PDF or binary MIME payload.
    NewRepresentation {
        /// MIME type advertised by the clipboard owner.
        mime: String,
        /// Encoded representation payload from the clipboard owner.
        bytes: Vec<u8>,
    },
    /// A newline-delimited freedesktop URI list of copied files and folders.
    NewFiles(String),
    /// A selection marked sensitive by the KDE password-manager hint.
    SecretHint,
}

/// Failure while connecting to or dispatching the Wayland clipboard protocol.
#[derive(Debug)]
pub struct ClipboardError {
    message: String,
}

impl ClipboardError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ClipboardError {}

/// Owns the current Wayland selection and reports new text selections.
pub struct Clipboard {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    data_device: DataDevice,
    manager: DataManager,
    _seat: WlSeat,
}

impl fmt::Debug for Clipboard {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Clipboard")
            .field("protocol", &self.data_device.protocol())
            .finish_non_exhaustive()
    }
}

impl Clipboard {
    /// Connect to the compositor and select ext-data-control, falling back to wlroots data-control.
    ///
    /// # Errors
    /// Returns an error when the Wayland connection, seat, or data-control manager is unavailable.
    pub fn connect() -> Result<Self, ClipboardError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| ClipboardError::new(format!("connecting to Wayland: {error}")))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|error| ClipboardError::new(format!("reading Wayland globals: {error}")))?;
        let queue_handle = queue.handle();
        let seat = globals
            .bind::<WlSeat, _, _>(&queue_handle, 1..=1, ())
            .map_err(|error| ClipboardError::new(format!("binding Wayland seat: {error}")))?;
        let manager = bind_manager(&globals, &queue_handle)?;
        let data_device = manager.get_data_device(&seat, &queue_handle, ());
        let mut state = State::default();
        queue.roundtrip(&mut state).map_err(|error| {
            ClipboardError::new(format!("initializing clipboard device: {error}"))
        })?;
        Ok(Self {
            connection,
            queue,
            state,
            data_device,
            manager,
            _seat: seat,
        })
    }

    /// Block until a new clipboard event arrives or the compositor disconnects.
    ///
    /// # Errors
    /// Returns an error if Wayland dispatch fails.
    pub fn next_event(&mut self) -> Result<ClipboardEvent, ClipboardError> {
        loop {
            if let Some(event) = self.state.events.pop_front() {
                return Ok(event);
            }
            self.queue
                .blocking_dispatch(&mut self.state)
                .map_err(|error| {
                    ClipboardError::new(format!("dispatching clipboard events: {error}"))
                })?;
        }
    }

    /// Set the regular clipboard selection to UTF-8 text.
    ///
    /// The compositor may request the payload later; this object retains it until replaced.
    ///
    /// # Errors
    /// Returns an error if sending the selection request fails.
    pub fn set_selection(&mut self, text: impl Into<String>) -> Result<(), ClipboardError> {
        self.set(text.into(), Role::Clipboard)
    }

    /// Set the primary selection (middle-click, and Shift+Insert in Alacritty) to UTF-8 text.
    ///
    /// # Errors
    /// Returns an error when the compositor has no primary selection or the request fails.
    pub fn set_primary_selection(&mut self, text: impl Into<String>) -> Result<(), ClipboardError> {
        if !self.supports_primary() {
            return Err(ClipboardError::new(
                "compositor does not offer the primary selection over data-control",
            ));
        }
        self.set(text.into(), Role::Primary)
    }

    /// Whether the compositor offers the primary selection to data-control clients.
    ///
    /// Compositors that support it send a `primary_selection` event when the
    /// device is created; wlroots needs `zwlr_data_control_manager_v1` version 2.
    #[must_use]
    pub const fn supports_primary(&self) -> bool {
        self.state.primary_supported
    }

    fn set(&mut self, text: String, role: Role) -> Result<(), ClipboardError> {
        self.manager.set_selection(
            &self.data_device,
            text,
            role,
            &self.connection,
            &self.queue.handle(),
            &mut self.state,
        )
    }

    /// Set the clipboard and, when `primary` is set and supported, the primary selection.
    ///
    /// The clipboard goes first: wlroots 0.18 cancels a data-control primary
    /// source when the same device sets the clipboard right after it.
    fn set_both(&mut self, text: String, primary: bool) -> Result<(), ClipboardError> {
        if primary && !self.supports_primary() {
            tracing::debug!("primary selection unsupported; setting the clipboard only");
        }
        if primary && self.supports_primary() {
            self.set(text.clone(), Role::Clipboard)?;
            return self.set(text, Role::Primary);
        }
        self.set(text, Role::Clipboard)
    }
}

/// Commands accepted by the clipboard thread started with [`spawn_watcher`].
#[derive(Debug)]
enum Command {
    SetSelection {
        text: String,
        primary: bool,
        reply: SyncSender<Result<(), ClipboardError>>,
    },
}

/// Handle to the clipboard thread; it owns the selection sources it creates.
#[derive(Clone, Debug)]
pub struct ClipboardHandle {
    mailbox: Mailbox<Command>,
}

impl ClipboardHandle {
    /// Make `text` the regular clipboard selection and wait until the compositor has the request.
    ///
    /// # Errors
    /// Returns an error when the clipboard thread has exited or the request fails.
    pub fn set_selection(&self, text: String) -> Result<(), ClipboardError> {
        self.set_selections(text, false)
    }

    /// Make `text` the clipboard selection and, when `primary` is set, the primary
    /// selection too, so a Shift+Insert that pastes PRIMARY gets the same text.
    /// Compositors without primary selection support get the clipboard only.
    ///
    /// # Errors
    /// Returns an error when the clipboard thread has exited or a request fails.
    pub fn set_selections(&self, text: String, primary: bool) -> Result<(), ClipboardError> {
        let (reply, response) = mpsc::sync_channel(1);
        self.mailbox
            .send(Command::SetSelection {
                text,
                primary,
                reply,
            })
            .map_err(|error| ClipboardError::new(error.to_string()))?;
        response
            .recv()
            .map_err(|_| ClipboardError::new("clipboard thread exited"))?
    }
}

/// Watch the clipboard on a dedicated Wayland connection and thread.
///
/// `on_event` runs on the clipboard thread for every new text selection made
/// by another client; selections set through the returned handle are not
/// reported back. The thread serves paste requests for selections it owns.
///
/// # Errors
/// Returns an error when the compositor lacks data-control or the thread cannot start.
pub fn spawn_watcher(
    mut on_event: impl FnMut(ClipboardEvent) + Send + 'static,
) -> Result<ClipboardHandle, ClipboardError> {
    let (mailbox, inbox) = wayland_loop::mailbox()
        .map_err(|error| ClipboardError::new(format!("creating clipboard mailbox: {error}")))?;
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("flycut-clipboard".into())
        .spawn(move || {
            let mut clipboard = match Clipboard::connect() {
                Ok(clipboard) => {
                    let _ = ready_tx.send(Ok(()));
                    clipboard
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            loop {
                while let Some(event) = clipboard.state.events.pop_front() {
                    on_event(event);
                }
                for command in inbox.drain() {
                    match command {
                        Command::SetSelection {
                            text,
                            primary,
                            reply,
                        } => {
                            let _ = reply.send(clipboard.set_both(text, primary));
                        }
                    }
                }
                if let Err(error) =
                    wayland_loop::wait(&mut clipboard.queue, &mut clipboard.state, &inbox)
                {
                    tracing::warn!(%error, "clipboard connection closed");
                    return;
                }
            }
        })
        .map_err(|error| ClipboardError::new(format!("starting clipboard thread: {error}")))?;
    ready_rx
        .recv()
        .map_err(|_| ClipboardError::new("clipboard thread exited during startup"))??;
    Ok(ClipboardHandle { mailbox })
}

#[derive(Debug)]
enum DataManager {
    Ext(ExtDataControlManagerV1),
    Zwlr(ZwlrDataControlManagerV1),
}

impl DataManager {
    fn get_data_device(&self, seat: &WlSeat, qh: &QueueHandle<State>, _: ()) -> DataDevice {
        match self {
            Self::Ext(manager) => DataDevice::Ext(manager.get_data_device(seat, qh, ())),
            Self::Zwlr(manager) => DataDevice::Zwlr(manager.get_data_device(seat, qh, ())),
        }
    }

    fn set_selection(
        &self,
        device: &DataDevice,
        text: String,
        role: Role,
        connection: &Connection,
        qh: &QueueHandle<State>,
        state: &mut State,
    ) -> Result<(), ClipboardError> {
        let source = match (self, device) {
            (Self::Ext(manager), DataDevice::Ext(device)) => {
                let source = manager.create_data_source(qh, ());
                for mime in TEXT_MIME_TYPES {
                    source.offer(mime.to_owned());
                }
                state.owned_text.insert(source.id(), text);
                match role {
                    Role::Clipboard => device.set_selection(Some(&source)),
                    Role::Primary => device.set_primary_selection(Some(&source)),
                }
                Source::Ext(source)
            }
            (Self::Zwlr(manager), DataDevice::Zwlr(device)) => {
                let source = manager.create_data_source(qh, ());
                for mime in TEXT_MIME_TYPES {
                    source.offer(mime.to_owned());
                }
                state.owned_text.insert(source.id(), text);
                match role {
                    Role::Clipboard => device.set_selection(Some(&source)),
                    Role::Primary => device.set_primary_selection(Some(&source)),
                }
                Source::Zwlr(source)
            }
            _ => return Err(ClipboardError::new("clipboard protocol mismatch")),
        };
        // A new source replaces (and the compositor cancels) our previous one in this role.
        state.sources.push((source, role));
        connection
            .flush()
            .map_err(|error| ClipboardError::new(format!("sending clipboard selection: {error}")))
    }
}

#[derive(Debug)]
enum DataDevice {
    Ext(ExtDataControlDeviceV1),
    Zwlr(ZwlrDataControlDeviceV1),
}

impl DataDevice {
    const fn protocol(&self) -> &'static str {
        match self {
            Self::Ext(_) => "ext-data-control-v1",
            Self::Zwlr(_) => "zwlr-data-control-unstable-v1",
        }
    }
}

/// Which selection a source we created serves.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Role {
    Clipboard,
    Primary,
}

#[derive(Debug)]
enum Source {
    Ext(ExtDataControlSourceV1),
    Zwlr(ZwlrDataControlSourceV1),
}

#[derive(Debug)]
enum Offer {
    Ext(ExtDataControlOfferV1),
    Zwlr(ZwlrDataControlOfferV1),
}

impl Offer {
    fn destroy(self) {
        match self {
            Self::Ext(offer) => offer.destroy(),
            Self::Zwlr(offer) => offer.destroy(),
        }
    }
}

#[derive(Default)]
struct State {
    events: VecDeque<ClipboardEvent>,
    offers: HashMap<wayland_client::backend::ObjectId, Vec<String>>,
    selection: Option<Offer>,
    owned_text: HashMap<wayland_client::backend::ObjectId, String>,
    sources: Vec<(Source, Role)>,
    primary_supported: bool,
}

fn bind_manager(
    globals: &GlobalList,
    qh: &QueueHandle<State>,
) -> Result<DataManager, ClipboardError> {
    let (has_ext, has_zwlr) = globals.contents().with_list(|items| {
        (
            items
                .iter()
                .any(|item| item.interface == "ext_data_control_manager_v1"),
            items
                .iter()
                .any(|item| item.interface == "zwlr_data_control_manager_v1"),
        )
    });
    if has_ext {
        if let Ok(manager) = globals.bind::<ExtDataControlManagerV1, _, _>(qh, 1..=1, ()) {
            return Ok(DataManager::Ext(manager));
        }
    }
    if has_zwlr {
        return globals
            .bind::<ZwlrDataControlManagerV1, _, _>(qh, 1..=2, ())
            .map(DataManager::Zwlr)
            .map_err(|error| {
                ClipboardError::new(format!("binding wlroots data control: {error}"))
            });
    }
    Err(ClipboardError::new(
        "compositor has no supported data-control manager",
    ))
}

/// Pick a text MIME representation from a data-control offer, preferring UTF-8 plain text.
#[must_use]
pub fn select_text_mime(mime_types: &[String]) -> Option<String> {
    TEXT_MIME_TYPES
        .iter()
        .find_map(|preferred| {
            mime_types
                .iter()
                .find(|mime| mime.trim().eq_ignore_ascii_case(preferred))
        })
        .cloned()
}

/// Select an allowed raster image representation, preferring PNG, JPEG, TIFF, then BMP.
#[must_use]
pub fn select_image_mime(mime_types: &[String], allowed: &str) -> Option<String> {
    IMAGE_MIME_TYPES.iter().find_map(|preferred| {
        if !allowed.split(',').any(|value| {
            value.trim().eq_ignore_ascii_case(preferred)
                || (preferred == &"image/x-icon"
                    && value
                        .trim()
                        .eq_ignore_ascii_case("image/vnd.microsoft.icon"))
                || (preferred == &"image/vnd.microsoft.icon"
                    && value.trim().eq_ignore_ascii_case("image/x-icon"))
        }) {
            return None;
        }
        mime_types
            .iter()
            .find(|mime| mime.trim().eq_ignore_ascii_case(preferred))
            .cloned()
    })
}

/// Decide whether offered MIME types may become a history entry.
#[must_use]
pub fn accepts_text_offer(mime_types: &[String], password_hint: Option<&str>) -> bool {
    !password_hint.is_some_and(|hint| hint.trim().eq_ignore_ascii_case("secret"))
        && select_text_mime(mime_types).is_some()
}

fn read_offer(
    offer: &Offer,
    mime: &str,
    connection: &Connection,
) -> Result<String, ClipboardError> {
    let bytes = read_offer_bytes(offer, mime, connection)?;
    String::from_utf8(bytes)
        .map_err(|error| ClipboardError::new(format!("clipboard text is not UTF-8: {error}")))
}

fn read_offer_bytes(
    offer: &Offer,
    mime: &str,
    connection: &Connection,
) -> Result<Vec<u8>, ClipboardError> {
    let mut file = match offer {
        Offer::Ext(offer) => {
            let (fd, request) = receive_fd()?;
            offer.receive(mime.to_owned(), fd.as_fd());
            drop(fd);
            File::from(request)
        }
        Offer::Zwlr(offer) => {
            let (fd, request) = receive_fd()?;
            offer.receive(mime.to_owned(), fd.as_fd());
            drop(fd);
            File::from(request)
        }
    };
    connection
        .flush()
        .map_err(|error| ClipboardError::new(format!("requesting clipboard text: {error}")))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| ClipboardError::new(format!("reading clipboard payload: {error}")))?;
    Ok(bytes)
}

fn receive_fd() -> Result<(OwnedFd, OwnedFd), ClipboardError> {
    use std::os::unix::net::UnixStream;
    let (reader, writer) = UnixStream::pair().map_err(|error| {
        ClipboardError::new(format!("creating clipboard transfer pipe: {error}"))
    })?;
    Ok((writer.into(), reader.into()))
}

fn process_selection(state: &mut State, offer: Option<Offer>, connection: &Connection) {
    if let Some(previous) = state.selection.take() {
        state.offers.remove(&offer_id(&previous));
        previous.destroy();
    }
    state.selection = offer;
    // While one of our clipboard sources is live the selection is ours: reading
    // it here would block on a send request this same thread must answer. A
    // live primary source does not make the clipboard ours.
    if state
        .sources
        .iter()
        .any(|(_, role)| *role == Role::Clipboard)
    {
        return;
    }
    let Some(offer) = state.selection.as_ref() else {
        return;
    };
    let Some(mimes) = state.offers.get(&offer_id(offer)) else {
        return;
    };
    let has_password_hint = mimes
        .iter()
        .any(|mime| mime.eq_ignore_ascii_case(PASSWORD_HINT_MIME));
    let mime_types: Vec<String> = mimes.clone();
    if let Some(mime) = mime_types.iter().find(|mime| {
        mime.eq_ignore_ascii_case("text/uri-list")
            || mime.eq_ignore_ascii_case("x-special/gnome-copied-files")
    }) {
        if let Ok(value) = read_offer(offer, mime, connection) {
            if !value.trim().is_empty() {
                state.events.push_back(ClipboardEvent::NewFiles(value));
                return;
            }
        }
    }
    if has_password_hint {
        let Ok(password_hint) = read_offer(offer, PASSWORD_HINT_MIME, connection) else {
            return;
        };
        if password_hint.trim().eq_ignore_ascii_case("secret") {
            state.events.push_back(ClipboardEvent::SecretHint);
            return;
        }
    }
    // PDF offers often also include a text fallback. Preserve the PDF bytes so
    // pre-copy plugins can unlock the document before it becomes history.
    if let Some(mime) = mime_types
        .iter()
        .find(|mime| mime.eq_ignore_ascii_case("application/pdf"))
    {
        if let Ok(bytes) = read_offer_bytes(offer, mime, connection) {
            if !bytes.is_empty() {
                state.events.push_back(ClipboardEvent::NewRepresentation {
                    mime: mime.clone(),
                    bytes,
                });
                return;
            }
        }
    }
    if let Some(mime) = select_text_mime(&mime_types) {
        if let Ok(text) = read_offer(offer, &mime, connection) {
            if !text.is_empty() {
                state.events.push_back(ClipboardEvent::NewText(text));
            }
        }
        return;
    }
    if let Some(mime) = select_image_mime(&mime_types, "image/png,image/jpeg,image/tiff,image/bmp,image/gif,image/webp,image/heic,image/heif,image/avif,image/jxl,image/x-icon,image/vnd.microsoft.icon,image/svg+xml")
    {
        if let Ok(bytes) = read_offer_bytes(offer, &mime, connection) {
            if !bytes.is_empty() {
                state
                    .events
                    .push_back(ClipboardEvent::NewImage { mime, bytes });
            }
        }
        return;
    }
    if let Some(mime) = select_binary_mime(&mime_types) {
        if let Ok(bytes) = read_offer_bytes(offer, &mime, connection) {
            if !bytes.is_empty() {
                state
                    .events
                    .push_back(ClipboardEvent::NewRepresentation { mime, bytes });
            }
        }
    }
}

/// Select the first offered MIME type that is not text, an image, or a protocol marker.
#[must_use]
pub fn select_binary_mime(mime_types: &[String]) -> Option<String> {
    mime_types
        .iter()
        .find(|mime| {
            let mime = mime.trim();
            !mime.is_empty()
                && !mime.starts_with("text/")
                && !mime.starts_with("image/")
                && !mime.eq_ignore_ascii_case(PASSWORD_HINT_MIME)
                && !mime.eq_ignore_ascii_case("text/uri-list")
                && !mime.eq_ignore_ascii_case("x-special/gnome-copied-files")
        })
        .cloned()
}

fn offer_id(offer: &Offer) -> wayland_client::backend::ObjectId {
    match offer {
        Offer::Ext(offer) => offer.id(),
        Offer::Zwlr(offer) => offer.id(),
    }
}

fn respond(fd: OwnedFd, mime: &str, state: &State, source_id: wayland_client::backend::ObjectId) {
    if !TEXT_MIME_TYPES
        .iter()
        .any(|accepted| accepted.eq_ignore_ascii_case(mime))
    {
        return;
    }
    if let Some(text) = state.owned_text.get(&source_id) {
        let mut file = File::from(fd);
        let _ = file.write_all(text.as_bytes());
    }
}

impl Dispatch<WlRegistry, wayland_client::globals::GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &wayland_client::globals::GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: SeatEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrDataControlManagerV1,
        _: wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    wayland_client::event_created_child!(State, ExtDataControlDeviceV1, [
        wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);

    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::Event,
        _: &(),
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::Event;
        match event {
            Event::DataOffer { id } => {
                state.offers.entry(id.id()).or_default();
            }
            Event::Selection { id } => process_selection(state, id.map(Offer::Ext), connection),
            // Primary selections are never captured; the event only proves support.
            Event::PrimarySelection { id } => {
                state.primary_supported = true;
                if let Some(offer) = id {
                    state.offers.remove(&offer.id());
                    offer.destroy();
                }
            }
            Event::Finished => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for State {
    wayland_client::event_created_child!(State, ZwlrDataControlDeviceV1, [
        wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);

    fn event(
        state: &mut Self,
        _: &ZwlrDataControlDeviceV1,
        event: wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_device_v1::Event,
        _: &(),
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_device_v1::Event;
        match event {
            Event::DataOffer { id } => {
                state.offers.entry(id.id()).or_default();
            }
            Event::Selection { id } => process_selection(state, id.map(Offer::Zwlr), connection),
            // Primary selections are never captured; the event only proves support.
            Event::PrimarySelection { id } => {
                state.primary_supported = true;
                if let Some(offer) = id {
                    state.offers.remove(&offer.id());
                    offer.destroy();
                }
            }
            Event::Finished => {}
            _ => {}
        }
    }
}

impl Dispatch<ExtDataControlOfferV1, ()> for State {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.offers.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for State {
    fn event(
        state: &mut Self,
        offer: &ZwlrDataControlOfferV1,
        event: wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.offers.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for State {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1::Event;
        match event {
            Event::Send { mime_type, fd } => respond(fd, &mime_type, state, source.id()),
            Event::Cancelled => {
                state.owned_text.remove(&source.id());
                state.sources.retain(|(item, _)| item.id() != source.id());
                source.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for State {
    fn event(
        state: &mut Self,
        source: &ZwlrDataControlSourceV1,
        event: wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_source_v1::Event;
        match event {
            Event::Send { mime_type, fd } => respond(fd, &mime_type, state, source.id()),
            Event::Cancelled => {
                state.owned_text.remove(&source.id());
                state.sources.retain(|(item, _)| item.id() != source.id());
                source.destroy();
            }
            _ => {}
        }
    }
}

impl Source {
    fn id(&self) -> wayland_client::backend::ObjectId {
        match self {
            Self::Ext(source) => source.id(),
            Self::Zwlr(source) => source.id(),
        }
    }
}

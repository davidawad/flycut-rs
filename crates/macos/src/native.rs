//! AppKit and CoreGraphics implementation, called from the application's main thread.

use std::{
    ffi::c_void,
    panic::AssertUnwindSafe,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    sync::{mpsc::Sender, Arc},
    time::Duration,
};

use flycut_core::{config::Config, history::Entry};
use flycut_render::{render_entry, BezelRenderer, EntryRender};
use flycut_ui::{tokens, Platform, PlatformError, Theme};
use objc2::{
    define_class, msg_send, rc::Retained, runtime::AnyObject, sel, AnyThread, DefinedClass,
    MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSColorSpace,
    NSEvent, NSEventMask, NSImage, NSImageScaling, NSImageView, NSMenu, NSMenuItem, NSPanel,
    NSPasteboard, NSResponder, NSScreen, NSStatusBar, NSStatusItem, NSWindow, NSWindowStyleMask,
    NSWorkspace,
};
use objc2_core_foundation::CGSize;
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGEvent,
    CGEventFlags, CGEventTapLocation, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_foundation::{
    ns_string, NSArray, NSData, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSObject,
    NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes,
    QLThumbnailGenerator,
};
use objc2_uniform_type_identifiers::{UTType, UTTypePNG};

use crate::{
    should_capture_text, status_menu_labels, BgraImage, HotKeyChord, COMMAND_MODIFIER,
    SHIFT_MODIFIER,
};

/// Bundle identifier of the app currently frontmost on the main thread.
#[must_use]
pub fn frontmost_application_identifier() -> Option<String> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()?
        .bundleIdentifier()
        .map(|identifier| identifier.to_string())
}

/// Whether the bezel panel is key and its key monitor should consume key-downs.
static BEZEL_TAKES_KEYS: AtomicBool = AtomicBool::new(false);

define_class!(
    // SAFETY:
    // - NSPanel has no subclassing requirements beyond calling its initializer.
    // - BezelPanel does not implement Drop.
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct BezelPanel;

    unsafe impl NSObjectProtocol for BezelPanel {}

    impl BezelPanel {
        /// Borderless windows refuse key status by default; the bezel needs it
        /// so Return, arrows, digits, Delete and Escape reach its key monitor.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        /// The bezel never becomes main, so the frontmost app keeps its main window.
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        /// Key-downs the monitor did not consume would otherwise beep.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, _event: &NSEvent) {}
    }
);

impl BezelPanel {
    fn new(mtm: MainThreadMarker, frame: NSRect, style: NSWindowStyleMask) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSPanel inherits NSWindow's designated initializer with this signature.
        unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        }
    }
}

const TEXT_TYPE: &str = "public.utf8-plain-text";

/// A request from the native status menu to the daemon.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusMenuAction {
    /// Paste the entry at this newest-first history index.
    Paste(usize),
    /// Remove every entry from history.
    ClearHistory,
    /// Stop the daemon.
    Quit,
}

#[derive(Debug)]
struct StatusTargetIvars(Sender<StatusMenuAction>);

define_class!(
    // SAFETY:
    // - NSObject has no subclassing requirements.
    // - StatusTarget does not implement Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusTargetIvars]
    struct StatusTarget;

    unsafe impl NSObjectProtocol for StatusTarget {}

    impl StatusTarget {
        #[unsafe(method(pasteEntry:))]
        fn paste_entry(&self, sender: &NSMenuItem) {
            if let Ok(index) = usize::try_from(sender.tag()) {
                let _ = self.ivars().0.send(StatusMenuAction::Paste(index));
            }
        }

        #[unsafe(method(clearHistory:))]
        fn clear_history(&self, _sender: &NSMenuItem) {
            let _ = self.ivars().0.send(StatusMenuAction::ClearHistory);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: &NSMenuItem) {
            let _ = self.ivars().0.send(StatusMenuAction::Quit);
        }
    }
);

/// A macOS menu-bar item with recent history and daemon actions.
pub struct MacStatusItem {
    _status_bar: objc2::rc::Retained<NSStatusBar>,
    _status_item: objc2::rc::Retained<NSStatusItem>,
    menu: objc2::rc::Retained<NSMenu>,
    target: objc2::rc::Retained<StatusTarget>,
    display_num: usize,
    display_len: usize,
    _main_thread: MainThreadMarker,
}

impl MacStatusItem {
    /// Create the menu-bar item and populate its initial recent-entry menu.
    #[must_use]
    pub fn new(
        mtm: MainThreadMarker,
        actions: Sender<StatusMenuAction>,
        display_num: usize,
        display_len: usize,
    ) -> Self {
        let status_bar = NSStatusBar::systemStatusBar();
        let status_item = status_bar.statusItemWithLength(-1.0);
        if let Some(button) = status_item.button(mtm) {
            button.setTitle(ns_string!("✂"));
            button.setToolTip(Some(ns_string!("Flycut clipboard history")));
        }
        let menu = NSMenu::new(mtm);
        let target = StatusTarget::alloc(mtm).set_ivars(StatusTargetIvars(actions));
        // SAFETY: NSObject's init selector has the documented zero-argument signature.
        let target = unsafe { msg_send![super(target), init] };
        status_item.setMenu(Some(&menu));
        Self {
            _status_bar: status_bar,
            _status_item: status_item,
            menu,
            target,
            display_num,
            display_len,
            _main_thread: mtm,
        }
    }

    /// Rebuild the menu from the newest-first history snapshot.
    pub fn update_history(&mut self, entries: &[Entry]) {
        self.menu.removeAllItems();
        let labels = status_menu_labels(entries, self.display_num, self.display_len);
        for (index, label) in labels.iter().enumerate() {
            let item = menu_item(label, sel!(pasteEntry:), &self.target, self._main_thread);
            item.setTag(isize::try_from(index).unwrap_or(isize::MAX));
            self.menu.addItem(&item);
        }
        if !labels.is_empty() {
            self.menu
                .addItem(&NSMenuItem::separatorItem(self._main_thread));
        }
        self.menu.addItem(&menu_item(
            "Clear history",
            sel!(clearHistory:),
            &self.target,
            self._main_thread,
        ));
        self.menu.addItem(&menu_item(
            "Quit",
            sel!(quit:),
            &self.target,
            self._main_thread,
        ));
    }
}

fn menu_item(
    title: &str,
    action: objc2::runtime::Sel,
    target: &StatusTarget,
    mtm: MainThreadMarker,
) -> objc2::rc::Retained<NSMenuItem> {
    // SAFETY: The selector is implemented by `StatusTarget` with the NSMenuItem sender signature.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            ns_string!(""),
        )
    };
    // SAFETY: target has the matching class, is retained by MacStatusItem, and outlives the menu.
    unsafe { item.setTarget(Some(target)) };
    item
}

/// Make the process a finished-launching accessory (menu-bar) application.
///
/// Call once on the main thread before registering the hotkey or creating
/// windows. Without `finishLaunching` and a pumped `NSApplication` event
/// queue, Carbon hotkey events and `NSEvent` monitors are never dispatched.
pub fn prepare_application(mtm: MainThreadMarker) {
    let application = NSApplication::sharedApplication(mtm);
    if !application.setActivationPolicy(NSApplicationActivationPolicy::Accessory) {
        tracing::warn!("could not set the macOS accessory activation policy");
    }
    if let Err(error) = catch_objc("finishing macOS launch", || application.finishLaunching()) {
        tracing::warn!(%error, "NSApplication finishLaunching failed");
    }
}

/// Seconds [`pump_events`] waits for the first event before returning.
const PUMP_WAIT_SECONDS: f64 = 0.02;

/// Dispatch pending AppKit and Carbon events, waiting briefly for the first.
///
/// Dequeuing through `NSApplication` is what delivers Carbon hotkey events to
/// their handler and runs `NSEvent` monitors, key windows and menu tracking;
/// running the `CFRunLoop` alone leaves them queued.
pub fn pump_events(mtm: MainThreadMarker) {
    let application = NSApplication::sharedApplication(mtm);
    let mut until = NSDate::dateWithTimeIntervalSinceNow(PUMP_WAIT_SECONDS);
    loop {
        // SAFETY: NSDefaultRunLoopMode is an immutable NSString constant exported by Foundation.
        let mode = unsafe { NSDefaultRunLoopMode };
        let next = catch_objc("reading the macOS event queue", || {
            application.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&until),
                mode,
                true,
            )
        });
        let Ok(Some(event)) = next else { break };
        if catch_objc("dispatching a macOS event", || {
            application.sendEvent(&event)
        })
        .is_err()
        {
            break;
        }
        until = NSDate::distantPast();
    }
    let _ = catch_objc("updating macOS windows", || application.updateWindows());
}

/// Privacy grants the daemon depends on, as reported at startup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Permissions {
    /// Accessibility (`AXIsProcessTrusted`): global key monitors and the bezel's
    /// view of key events in other apps.
    pub accessibility: bool,
    /// Posting synthesized events (`CGPreflightPostEventAccess`): Cmd+V paste.
    pub post_events: bool,
    /// Input Monitoring (`CGPreflightListenEventAccess`): global key and
    /// `flagsChanged` monitors that see modifier release in other apps.
    pub listen_events: bool,
}

impl Permissions {
    /// Whether every grant is present.
    #[must_use]
    pub const fn all_granted(self) -> bool {
        self.accessibility && self.post_events && self.listen_events
    }
}

/// Check Accessibility, event posting and Input Monitoring, prompting for any
/// missing grant. macOS shows each prompt once per app; grants apply after
/// the app restarts.
pub fn check_permissions() -> Permissions {
    // SAFETY: kAXTrustedCheckOptionPrompt is an immutable CFString constant
    // exported by HIServices, toll-free bridged to NSString.
    let prompt_key: &NSString = unsafe { kAXTrustedCheckOptionPrompt };
    let yes = NSNumber::new_bool(true);
    let options = NSDictionary::<NSString, NSNumber>::from_slices(&[prompt_key], &[&*yes]);
    let options_ptr: *const NSDictionary<NSString, NSNumber> = &*options;
    // SAFETY: options is a live NSDictionary, toll-free bridged to CFDictionaryRef.
    let accessibility = unsafe { AXIsProcessTrustedWithOptions(options_ptr.cast()) };
    // SAFETY: CoreGraphics access checks take no arguments and only read TCC state.
    let post_events = unsafe { CGPreflightPostEventAccess() || CGRequestPostEventAccess() };
    // SAFETY: as above.
    let listen_events = unsafe { CGPreflightListenEventAccess() || CGRequestListenEventAccess() };
    Permissions {
        accessibility,
        post_events,
        listen_events,
    }
}

/// Current hardware modifier flags, in `NSEvent` bits.
#[must_use]
pub fn current_modifier_flags() -> u64 {
    NSEvent::modifierFlags_class().bits() as u64
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: &'static NSString;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

/// Poll-based observer for the general pasteboard.
///
/// Call [`poll`](Self::poll) on the AppKit main thread. The observer reads the
/// pasteboard only after its change count advances and ignores concealed and
/// transient clipboard contents.
pub struct PasteboardWatcher {
    pasteboard: objc2::rc::Retained<NSPasteboard>,
    last_change_count: isize,
    secret_hint_pending: bool,
}

/// A clipboard item read from the macOS general pasteboard.
pub enum PasteboardItem {
    /// UTF-8 text.
    Text(String),
    /// Encoded image bytes and their original public pasteboard MIME type.
    Image {
        /// MIME type corresponding to the public pasteboard type.
        mime: String,
        /// Original encoded payload.
        bytes: Vec<u8>,
    },
    /// Opaque Adobe PDF representation.
    Representation {
        /// MIME type corresponding to the pasteboard type.
        mime: String,
        /// Original encoded payload.
        bytes: Vec<u8>,
    },
    /// One or more original file paths copied in Finder.
    Files(Vec<String>),
}

/// Generate a PNG preview with Quick Look Thumbnailing for a filesystem path.
///
/// # Errors
/// Returns an error when Quick Look cannot make a preview or the generated file cannot be read.
pub fn quicklook_thumbnail(path: &str) -> Result<Vec<u8>, String> {
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
        time::Duration,
    };

    static NEXT_PREVIEW_ID: AtomicU64 = AtomicU64::new(0);
    let preview_id = NEXT_PREVIEW_ID.fetch_add(1, Ordering::Relaxed);
    let output_path = std::env::temp_dir().join(format!(
        "flycut-quicklook-{}-{preview_id}.png",
        std::process::id()
    ));
    let _ = fs::remove_file(&output_path);
    let source_url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let output_url = NSURL::fileURLWithPath(&NSString::from_str(&output_path.to_string_lossy()));
    let request = unsafe {
        QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
            QLThumbnailGenerationRequest::alloc(),
            &source_url,
            CGSize::new(384.0, 384.0),
            1.0,
            QLThumbnailGenerationRequestRepresentationTypes::All,
        )
    };
    let generator = unsafe { QLThumbnailGenerator::sharedGenerator() };
    let (sender, receiver) = std::sync::mpsc::channel();
    let completion = block2::RcBlock::new(move |error: *mut objc2_foundation::NSError| {
        let _ = sender.send(error.is_null());
    });
    // SAFETY: the framework exposes `UTTypePNG` as a process-lifetime singleton.
    let content_type: &UTType = unsafe { UTTypePNG };
    // SAFETY: the request, URLs, and copied block remain alive through this call; Quick Look owns
    // a copy of the block until it invokes the documented completion callback.
    unsafe {
        generator.saveBestRepresentationForRequest_toFileAtURL_asContentType_completionHandler(
            &request,
            &output_url,
            content_type,
            &completion,
        );
    }
    let generated = match receiver.recv_timeout(Duration::from_secs(8)) {
        Ok(generated) => generated,
        Err(error) => {
            // SAFETY: this generator created the request and owns its cancellation lifecycle.
            unsafe { generator.cancelRequest(&request) };
            let _ = fs::remove_file(&output_path);
            return Err(format!("waiting for Quick Look thumbnail: {error}"));
        }
    };
    if !generated {
        let _ = fs::remove_file(&output_path);
        return Err("Quick Look could not generate a preview".to_owned());
    }
    let result =
        fs::read(&output_path).map_err(|error| format!("reading Quick Look preview: {error}"));
    let _ = fs::remove_file(output_path);
    result
}

impl PasteboardWatcher {
    /// Begin watching the system general pasteboard.
    #[must_use]
    pub fn new(_mtm: MainThreadMarker) -> Self {
        let pasteboard = NSPasteboard::generalPasteboard();
        let last_change_count = pasteboard.changeCount();
        Self {
            pasteboard,
            last_change_count,
            secret_hint_pending: false,
        }
    }

    /// Return a new text or image item once per pasteboard change.
    pub fn poll(&mut self, images_enabled: bool, mime_types: &str) -> Option<PasteboardItem> {
        let change_count = self.pasteboard.changeCount();
        if change_count == self.last_change_count {
            return None;
        }
        self.last_change_count = change_count;
        self.secret_hint_pending = false;

        let types = self.pasteboard.types()?;
        let type_names: Vec<String> = types.iter().map(|kind| kind.to_string()).collect();
        let borrowed_types: Vec<&str> = type_names.iter().map(String::as_str).collect();
        self.secret_hint_pending = borrowed_types.iter().any(|kind| {
            *kind == "org.nspasteboard.ConcealedType" || *kind == "org.nspasteboard.TransientType"
        });
        if borrowed_types.contains(&"public.file-url") {
            let file_url_type = NSString::from_str("public.file-url");
            if let Some(items) = self.pasteboard.pasteboardItems() {
                let paths: Vec<String> = items
                    .iter()
                    .filter_map(|item| {
                        item.stringForType(&file_url_type)
                            .and_then(|value| NSURL::URLWithString(&value))
                            .and_then(|url| url.path())
                            .map(|path| path.to_string())
                    })
                    .collect();
                if !paths.is_empty() {
                    return Some(PasteboardItem::Files(paths));
                }
            }
        }
        if borrowed_types.contains(&"com.adobe.pdf") {
            let pdf_type = NSString::from_str("com.adobe.pdf");
            if let Some(data) = self.pasteboard.dataForType(&pdf_type) {
                let length = data.length();
                if length > 0 {
                    let mut bytes = vec![0; length];
                    let target = std::ptr::NonNull::new(bytes.as_mut_ptr().cast())?;
                    unsafe { data.getBytes_length(target, length) };
                    return Some(PasteboardItem::Representation {
                        mime: "application/pdf".to_owned(),
                        bytes,
                    });
                }
            }
        }
        if should_capture_text(&borrowed_types, Some("text")) {
            let text_type = NSString::from_str(TEXT_TYPE);
            if let Some(text) = self.pasteboard.stringForType(&text_type).or_else(|| {
                types.iter().find_map(|kind| {
                    let name = kind.to_string();
                    (name.starts_with("public.") && name.contains("text"))
                        .then(|| self.pasteboard.stringForType(&kind))
                        .flatten()
                })
            }) {
                let value = text.to_string();
                if should_capture_text(&borrowed_types, Some(&value)) {
                    return Some(PasteboardItem::Text(value));
                }
            }
        }
        if !images_enabled
            || borrowed_types.iter().any(|kind| {
                *kind == "org.nspasteboard.ConcealedType"
                    || *kind == "org.nspasteboard.TransientType"
            })
        {
            return None;
        }
        for (pasteboard_type, mime) in [("public.png", "image/png"), ("public.tiff", "image/tiff")]
        {
            if !mime_types
                .split(',')
                .any(|allowed| allowed.trim().eq_ignore_ascii_case(mime))
                || !borrowed_types.contains(&pasteboard_type)
            {
                continue;
            }
            let kind = NSString::from_str(pasteboard_type);
            let Some(data) = self.pasteboard.dataForType(&kind) else {
                continue;
            };
            let length = data.length();
            let mut bytes = vec![0; length];
            if length > 0 {
                let target = std::ptr::NonNull::new(bytes.as_mut_ptr().cast())?;
                unsafe { data.getBytes_length(target, length) };
                return Some(PasteboardItem::Image {
                    mime: mime.to_owned(),
                    bytes,
                });
            }
        }
        None
    }

    /// Take and clear the sensitive-item marker observed by the previous poll.
    pub fn take_secret_hint(&mut self) -> bool {
        std::mem::take(&mut self.secret_hint_pending)
    }
}

/// Native macOS platform adapter.
///
/// Construct and use this type on the AppKit main thread; the
/// [`MainThreadMarker`] it holds makes it `!Send`, so every AppKit call it
/// makes stays there. Its panel is a borderless, non-activating floating panel
/// containing the shared renderer's pixels as a premultiplied BGRA `CGImage`.
/// It refreshes pixels when macOS changes effective appearance or accent.
///
/// Objective-C exceptions raised by AppKit are caught and returned as
/// [`PlatformError`]s carrying the `NSException` reason, because an exception
/// unwinding into Rust aborts the process.
pub struct MacPlatform {
    panel: Retained<BezelPanel>,
    image_view: objc2::rc::Retained<NSImageView>,
    renderer: BezelRenderer,
    config: Config,
    current: Option<(Entry, usize, usize, Theme)>,
    observed_system: Option<SystemTheme>,
    main_thread: MainThreadMarker,
}

/// Effective appearance and sRGB accent hex reported by AppKit.
type SystemTheme = (flycut_ui::Appearance, Option<String>);

/// Fallback panel frame when AppKit reports no main screen.
const FALLBACK_SCREEN: NSSize = NSSize::new(1280.0, 800.0);

impl MacPlatform {
    /// Create the native bezel.
    #[must_use]
    pub fn new(mtm: MainThreadMarker, config: &Config) -> Self {
        // Initialize AppKit before constructing its windows and panels.
        let _application = objc2_app_kit::NSApplication::sharedApplication(mtm);
        let (frame, _scale) = screen_geometry(mtm);
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = BezelPanel::new(mtm, frame, style);
        panel.setFloatingPanel(true);
        // The image view never wants key status, so "only if needed" would keep
        // keyboard input in the frontmost app.
        panel.setBecomesKeyOnlyIfNeeded(false);
        panel.setHidesOnDeactivate(false);
        panel.setHasShadow(false);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));

        let image_view = NSImageView::initWithFrame(NSImageView::alloc(mtm), frame);
        image_view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        panel.setContentView(Some(&image_view));

        Self {
            panel,
            image_view,
            renderer: BezelRenderer::new(),
            config: config.clone(),
            current: None,
            observed_system: None,
            main_thread: mtm,
        }
    }

    /// Re-render an open panel when macOS changes effective appearance or accent.
    ///
    /// Returns whether the panel was re-rendered. Failures are logged.
    pub fn refresh_effective_theme(&mut self) -> bool {
        let Some((entry, position, total, theme)) = self.current.clone() else {
            return false;
        };
        let mtm = self.main_thread;
        let signature = match catch_objc("reading macOS appearance", || system_theme(mtm)) {
            Ok(signature) => signature,
            Err(error) => {
                tracing::warn!(%error, "could not read macOS appearance");
                return false;
            }
        };
        if self.observed_system.as_ref() == Some(&signature) {
            return false;
        }
        match self.show_bezel(&entry, position, total, &theme) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "could not re-render macOS bezel");
                false
            }
        }
    }

    /// Whether the bezel panel is currently on screen.
    #[must_use]
    pub fn is_bezel_visible(&self) -> bool {
        self.panel.isVisible()
    }

    /// Translate a native `flagsChanged` event into a core modifier release.
    #[must_use]
    pub fn flags_changed(&self, flags: u64) -> Option<flycut_core::bezel::Input> {
        crate::modifier_release_input(flags, COMMAND_MODIFIER | SHIFT_MODIFIER)
    }

    /// Whether the bezel panel holds keyboard focus.
    #[must_use]
    pub fn is_bezel_key(&self) -> bool {
        self.panel.isKeyWindow()
    }

    /// Write text to the general pasteboard without synthesizing a paste chord.
    pub fn set_clipboard(&mut self, text: &str) -> Result<(), PlatformError> {
        let written = catch_objc("writing the macOS pasteboard", || {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            let text = NSString::from_str(text);
            let kind = NSString::from_str(TEXT_TYPE);
            pasteboard.setString_forType(&text, &kind)
        })?;
        if !written {
            return Err(PlatformError {
                message: "could not write text to the macOS pasteboard".to_owned(),
            });
        }
        Ok(())
    }

    /// Write original encoded image bytes to NSPasteboard under their public type.
    pub fn set_image_clipboard(&mut self, mime: &str, bytes: &[u8]) -> Result<(), PlatformError> {
        let pasteboard_type = match mime {
            "image/png" => "public.png",
            "image/jpeg" => "public.jpeg",
            "image/tiff" => "public.tiff",
            "image/bmp" => "com.microsoft.bmp",
            "image/gif" => "com.compuserve.gif",
            "image/heic" | "image/heif" => "public.heic",
            "image/webp" => "org.webmproject.webp",
            "image/avif" => "public.avif",
            "image/svg+xml" => "public.svg-image",
            "image/jxl" => "org.jpeg-xl",
            _ => mime,
        };
        let written = catch_objc("writing an image to the macOS pasteboard", || {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            let data = unsafe { NSData::dataWithBytes_length(bytes.as_ptr().cast(), bytes.len()) };
            let kind = NSString::from_str(pasteboard_type);
            pasteboard.setData_forType(Some(&data), &kind)
        })?;
        if !written {
            return Err(PlatformError {
                message: "could not write image data to the macOS pasteboard".to_owned(),
            });
        }
        Ok(())
    }

    /// Write an original non-image representation to NSPasteboard.
    pub fn set_representation_clipboard(
        &mut self,
        mime: &str,
        bytes: &[u8],
    ) -> Result<(), PlatformError> {
        let pasteboard_type = match mime {
            "text/html" => "public.html",
            "text/rtf" | "application/rtf" => "public.rtf",
            _ => mime,
        };
        let written = catch_objc(
            "writing an original representation to the macOS pasteboard",
            || {
                let pasteboard = NSPasteboard::generalPasteboard();
                pasteboard.clearContents();
                let data =
                    unsafe { NSData::dataWithBytes_length(bytes.as_ptr().cast(), bytes.len()) };
                let kind = NSString::from_str(pasteboard_type);
                pasteboard.setData_forType(Some(&data), &kind)
            },
        )?;
        if !written {
            return Err(PlatformError {
                message: format!("could not write {mime} to the macOS pasteboard"),
            });
        }
        Ok(())
    }

    /// Write every format of a live modifier plan as one pasteboard item.
    /// Text, HTML, and RTF map to their public types; plain text stays present
    /// beside any rich format.
    pub fn set_formats_clipboard(
        &mut self,
        formats: &[(String, String)],
    ) -> Result<(), PlatformError> {
        let written = catch_objc(
            "writing live modifier formats to the macOS pasteboard",
            || {
                let pasteboard = NSPasteboard::generalPasteboard();
                pasteboard.clearContents();
                formats.iter().all(|(mime, data)| {
                    let pasteboard_type = match mime.as_str() {
                        "text/plain" => TEXT_TYPE,
                        "text/html" => "public.html",
                        "text/rtf" => "public.rtf",
                        other => other,
                    };
                    let text = NSString::from_str(data);
                    let kind = NSString::from_str(pasteboard_type);
                    pasteboard.setString_forType(&text, &kind)
                })
            },
        )?;
        if !written {
            return Err(PlatformError {
                message: "could not write live modifier formats to the macOS pasteboard".to_owned(),
            });
        }
        Ok(())
    }

    /// Publish original file paths in the Finder file-list pasteboard format.
    pub fn set_files_clipboard(&mut self, paths: &[String]) -> Result<(), PlatformError> {
        if paths.is_empty() {
            return Err(PlatformError {
                message: "cannot paste an empty file list".to_owned(),
            });
        }
        let paths = paths
            .iter()
            .map(|path| NSString::from_str(path))
            .collect::<Vec<_>>();
        let property_list = NSArray::from_retained_slice(&paths);
        let file_names_type = NSString::from_str("NSFilenamesPboardType");
        let written = catch_objc("writing file URLs to the macOS pasteboard", || {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            // SAFETY: NSArray<NSString> is the documented property-list shape for this legacy Finder type.
            unsafe { pasteboard.setPropertyList_forType(&property_list, &file_names_type) }
        })?;
        if !written {
            return Err(PlatformError {
                message: "could not write file URLs to the macOS pasteboard".to_owned(),
            });
        }
        Ok(())
    }

    /// Publish files, wait for the target application, and synthesize Cmd+V.
    pub fn paste_files(
        &mut self,
        paths: &[String],
        settle_delay: Duration,
    ) -> Result<(), PlatformError> {
        self.set_files_clipboard(paths)?;
        std::thread::sleep(settle_delay);
        post_command_v().map_err(|message| PlatformError { message })
    }

    /// Publish an image, wait for the target application, and synthesize Cmd+V.
    pub fn paste_image(
        &mut self,
        mime: &str,
        bytes: &[u8],
        settle_delay: Duration,
    ) -> Result<(), PlatformError> {
        self.set_image_clipboard(mime, bytes)?;
        std::thread::sleep(settle_delay);
        post_command_v().map_err(|message| PlatformError { message })
    }

    /// Wait for the target application and synthesize Cmd+V for the current pasteboard contents.
    pub fn paste_current_clipboard(&mut self, settle_delay: Duration) -> Result<(), PlatformError> {
        std::thread::sleep(settle_delay);
        post_command_v().map_err(|message| PlatformError { message })
    }
}

impl Platform for MacPlatform {
    fn show_bezel(
        &mut self,
        entry: &Entry,
        position: usize,
        total: usize,
        theme: &Theme,
    ) -> Result<(), PlatformError> {
        let mtm = self.main_thread;
        let (frame, scale) = catch_objc("reading macOS screen geometry", || screen_geometry(mtm))?;
        let signature = catch_objc("reading macOS appearance", || system_theme(mtm))?;
        let mut current_theme = theme.clone();
        current_theme.appearance = signature.0;
        if let Some(accent) = &signature.1 {
            current_theme.accent = Some(accent.clone());
        }
        let resolved = tokens::resolve(&current_theme, &self.config);
        let rendered = render_entry(
            &mut self.renderer,
            &EntryRender {
                output: (
                    frame.size.width.max(1.0) as u32,
                    frame.size.height.max(1.0) as u32,
                ),
                scale,
                entry,
                position,
                total,
                theme: &resolved,
                config: &self.config,
            },
        )
        .map_err(|error| PlatformError {
            message: format!("rendering macOS bezel: {error}"),
        })?;
        let pixmap = &rendered.pixmap;
        let bitmap =
            BgraImage::from_premultiplied_rgba(pixmap.width(), pixmap.height(), pixmap.data())
                .ok_or_else(|| PlatformError {
                    message: format!(
                        "rendered macOS bezel has invalid size {}x{}",
                        pixmap.width(),
                        pixmap.height()
                    ),
                })?;
        let image = cg_image(&bitmap).ok_or_else(|| PlatformError {
            message: format!(
                "creating {}x{} CGImage for macOS bezel",
                bitmap.width(),
                bitmap.height()
            ),
        })?;
        let (panel, image_view) = (&self.panel, &self.image_view);
        catch_objc("showing macOS bezel", || {
            // The point size maps the backing-scale pixels onto the screen frame.
            let image = NSImage::initWithCGImage_size(NSImage::alloc(), &image, frame.size);
            image_view.setImage(Some(&image));
            image_view.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), frame.size));
            panel.setFrame_display(frame, true);
            // The non-activating panel takes key status without activating the
            // daemon, so the frontmost app stays active and receives the paste.
            panel.orderFrontRegardless();
            panel.makeKeyWindow();
        })?;
        BEZEL_TAKES_KEYS.store(true, Ordering::Release);
        if !self.panel.isKeyWindow() {
            tracing::debug!("macOS bezel shown but did not become the key window");
        }
        self.observed_system = Some(signature);
        self.current = Some((entry.clone(), position, total, theme.clone()));
        Ok(())
    }

    fn hide_bezel(&mut self) -> Result<(), PlatformError> {
        self.current = None;
        BEZEL_TAKES_KEYS.store(false, Ordering::Release);
        let panel = &self.panel;
        catch_objc("hiding macOS bezel", || panel.orderOut(None))
    }

    fn paste(&mut self, text: &str, _chord: &str) -> Result<(), PlatformError> {
        self.set_clipboard(text)?;
        post_command_v().map_err(|message| PlatformError { message })
    }
}

/// Run AppKit calls, turning a raised Objective-C exception into an error.
///
/// An exception unwinding through Rust frames aborts the process ("Rust
/// cannot catch foreign exceptions"), so every AppKit sequence the daemon
/// drives goes through here. The error and log carry the exception's name and
/// reason.
fn catch_objc<R>(action: &str, body: impl FnOnce() -> R) -> Result<R, PlatformError> {
    objc2::exception::catch(AssertUnwindSafe(body)).map_err(|exception| {
        let reason = exception.map_or_else(
            || "nil exception".to_owned(),
            |exception| format!("{exception:?}"),
        );
        tracing::error!(action, %reason, "Objective-C exception raised");
        PlatformError {
            message: format!("{action}: Objective-C {reason}"),
        }
    })
}

/// Main screen frame in points and its integer backing scale factor.
fn screen_geometry(mtm: MainThreadMarker) -> (NSRect, u32) {
    NSScreen::mainScreen(mtm).map_or_else(
        || (NSRect::new(NSPoint::new(0.0, 0.0), FALLBACK_SCREEN), 1),
        |screen| {
            let scale = screen.backingScaleFactor().round().max(1.0) as u32;
            (screen.frame(), scale)
        },
    )
}

/// Build a CoreGraphics image that copies `bitmap`'s premultiplied BGRA pixels.
fn cg_image(bitmap: &BgraImage) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(bitmap.pixels());
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // SAFETY: kCGColorSpaceSRGB is an immutable CFString constant exported by CoreGraphics.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // Premultiplied alpha in the first byte of a little-endian 32-bit word is
    // B, G, R, A in memory: exactly BgraImage's layout.
    let info = CGBitmapInfo(
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
    );
    // SAFETY: decode is null (no remapping); the provider owns a copy of exactly
    // height * bytes_per_row bytes, which BgraImage guarantees.
    unsafe {
        CGImage::new(
            bitmap.width(),
            bitmap.height(),
            bitmap.bits_per_component(),
            bitmap.bits_per_pixel(),
            bitmap.bytes_per_row(),
            Some(&space),
            info,
            Some(&provider),
            ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

/// Effective light/dark appearance and the system accent as sRGB hex.
///
/// `controlAccentColor` is a dynamic catalog colour; reading its components
/// directly raises `NSInvalidArgumentException`, so it is converted to sRGB
/// first. The accent is `None` when that conversion is not possible.
fn system_theme(mtm: MainThreadMarker) -> SystemTheme {
    let appearance = NSApplication::sharedApplication(mtm)
        .effectiveAppearance()
        .name();
    let appearance_name: &NSString = appearance.as_ref();
    let appearance = if appearance_name.to_string().contains("DarkAqua") {
        flycut_ui::Appearance::Dark
    } else {
        flycut_ui::Appearance::Light
    };
    let accent = NSColor::controlAccentColor()
        .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
        .map(|accent| {
            let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
            format!(
                "#{:02x}{:02x}{:02x}",
                channel(accent.redComponent()),
                channel(accent.greenComponent()),
                channel(accent.blueComponent()),
            )
        });
    (appearance, accent)
}

fn post_command_v() -> Result<(), String> {
    let command = CGEventFlags::MaskCommand;
    let events = [
        (0x37, true, command),
        (0x09, true, command),
        (0x09, false, command),
        (0x37, false, CGEventFlags::empty()),
    ];
    for (key, down, flags) in events {
        let event = CGEvent::new_keyboard_event(None, key, down)
            .ok_or_else(|| "could not create a macOS keyboard event".to_owned())?;
        CGEvent::set_flags(Some(&event), flags);
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    Ok(())
}

/// Carbon registration handle for a global hotkey.
///
/// Register with the application's event target and pass a C callback which
/// sends the hotkey action into the application's event loop.
pub struct CarbonHotKey {
    reference: EventHotKeyRef,
}

/// Global and local `flagsChanged` monitors that report when a registered
/// hotkey's modifiers have all been released.
///
/// The global monitor sees modifier changes while another app is key; the
/// local one sees them while the bezel panel is key.
pub struct ModifierReleaseMonitor {
    global: Retained<AnyObject>,
    local: Retained<AnyObject>,
}

/// A registered macOS hotkey with its modifier-release, Escape and bezel key monitors.
pub struct MacHotKey {
    _hotkey: CarbonHotKey,
    _release_monitor: ModifierReleaseMonitor,
    _escape_monitor: EscapeMonitor,
    _key_monitor: KeyMonitor,
}

/// Global key observer that invokes cancellation when Escape is pressed.
pub struct EscapeMonitor {
    monitor: Retained<AnyObject>,
}

/// Local key-down monitor that hands every key press to the daemon while the
/// bezel panel is key, consuming it so the panel never beeps.
pub struct KeyMonitor {
    monitor: Retained<AnyObject>,
}

impl MacHotKey {
    /// Register the configured chord and its monitors.
    ///
    /// `on_press` runs for each hotkey press, `on_release` when the chord's
    /// modifiers are all released, `on_escape` for Escape in another app,
    /// `on_key` with the virtual key code and `NSEvent` modifier flags of each
    /// key-down the bezel receives, and `on_flags` with the raw flags and
    /// timestamp (milliseconds) of every `flagsChanged` event, for live
    /// modifier edge tracking. Every callback runs on the main thread.
    ///
    /// # Errors
    ///
    /// Returns a message when a monitor cannot be installed or Carbon rejects
    /// the hotkey (for example, another app already owns the chord).
    pub fn register(
        chord: HotKeyChord,
        on_press: extern "C" fn(),
        on_release: extern "C" fn(),
        on_escape: extern "C" fn(),
        on_key: extern "C" fn(u16, u64),
        on_flags: extern "C" fn(u64, u64),
    ) -> Result<Self, String> {
        let release_monitor =
            ModifierReleaseMonitor::install(chord.event_modifier_flags(), on_release, on_flags)?;
        let escape_monitor = EscapeMonitor::install(on_escape)?;
        let key_monitor = KeyMonitor::install(on_key)?;
        let hotkey = CarbonHotKey::register(chord, on_press)?;
        Ok(Self {
            _hotkey: hotkey,
            _release_monitor: release_monitor,
            _escape_monitor: escape_monitor,
            _key_monitor: key_monitor,
        })
    }
}

impl KeyMonitor {
    /// Install the local key-down monitor.
    ///
    /// # Errors
    ///
    /// Returns a message when AppKit refuses the monitor.
    pub fn install(callback: extern "C" fn(u16, u64)) -> Result<Self, String> {
        let block =
            block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
                if !BEZEL_TAKES_KEYS.load(Ordering::Acquire) {
                    return event.as_ptr();
                }
                // SAFETY: AppKit guarantees the event pointer is live for this block call.
                let event_ref = unsafe { event.as_ref() };
                let key_code = event_ref.keyCode();
                let flags = event_ref.modifierFlags().bits() as u64;
                tracing::debug!(key_code, flags, "macOS bezel key down");
                callback(key_code, flags);
                ptr::null_mut()
            });
        // SAFETY: the block returns either the live event it was given or null.
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        }
        .ok_or_else(|| "could not install the macOS bezel key monitor".to_owned())?;
        Ok(Self { monitor })
    }
}

impl Drop for KeyMonitor {
    fn drop(&mut self) {
        // SAFETY: the token is the object returned by NSEvent's local monitor API.
        unsafe { NSEvent::removeMonitor(&self.monitor) };
    }
}

impl EscapeMonitor {
    fn install(callback: extern "C" fn()) -> Result<Self, String> {
        let block = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
            // AppKit guarantees the event pointer is live for this block call.
            let key_code = unsafe { event.as_ref() }.keyCode();
            if key_code == 53 {
                callback();
            }
        });
        let monitor =
            NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
                .ok_or_else(|| "could not install the macOS Escape monitor".to_owned())?;
        Ok(Self { monitor })
    }
}

impl Drop for EscapeMonitor {
    fn drop(&mut self) {
        // The token is the object returned by NSEvent's global monitor API.
        unsafe { NSEvent::removeMonitor(&self.monitor) };
    }
}

impl ModifierReleaseMonitor {
    /// Install global and local AppKit `flagsChanged` monitors for the
    /// required flags. The callback runs on the main thread after a held
    /// modifier chord transitions to fully released; `on_flags` receives the
    /// raw flags and event timestamp in milliseconds of every report.
    ///
    /// # Errors
    ///
    /// Returns a message when AppKit refuses either monitor.
    pub fn install(
        required_modifiers: u64,
        callback: extern "C" fn(),
        on_flags: extern "C" fn(u64, u64),
    ) -> Result<Self, String> {
        let held = Arc::new(AtomicBool::new(false));
        let observe = move |event: &NSEvent| {
            let flags = event.modifierFlags().bits() as u64;
            // NSEvent timestamps are seconds since boot; sub-millisecond detail is not needed.
            let timestamp_ms = (event.timestamp() * 1000.0) as u64;
            on_flags(flags, timestamp_ms);
            if flags & required_modifiers != 0 {
                held.store(true, Ordering::Relaxed);
            } else if held.swap(false, Ordering::Relaxed) {
                tracing::debug!(flags, "macOS hotkey modifiers released");
                callback();
            }
        };
        let global_observe = observe.clone();
        let global_block = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
            // SAFETY: AppKit supplies a live event object for the duration of this callback.
            global_observe(unsafe { event.as_ref() });
        });
        let local_block =
            block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit supplies a live event object for the duration of this callback.
                observe(unsafe { event.as_ref() });
                event.as_ptr()
            });
        let global = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
            NSEventMask::FlagsChanged,
            &global_block,
        )
        .ok_or_else(|| "could not install the global macOS flagsChanged monitor".to_owned())?;
        // SAFETY: the block returns the live event it was given.
        let local = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::FlagsChanged,
                &local_block,
            )
        };
        let Some(local) = local else {
            // SAFETY: the token is the object returned by NSEvent's global monitor API.
            unsafe { NSEvent::removeMonitor(&global) };
            return Err("could not install the local macOS flagsChanged monitor".to_owned());
        };
        Ok(Self { global, local })
    }
}

impl Drop for ModifierReleaseMonitor {
    fn drop(&mut self) {
        // SAFETY: both tokens are objects returned by NSEvent's monitor APIs.
        unsafe { NSEvent::removeMonitor(&self.global) };
        // SAFETY: as above.
        unsafe { NSEvent::removeMonitor(&self.local) };
    }
}

impl CarbonHotKey {
    /// Register the configured hotkey. `callback` receives each hotkey press.
    pub fn register(chord: HotKeyChord, callback: extern "C" fn()) -> Result<Self, String> {
        static HANDLER: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        HOTKEY_CALLBACK
            .set(callback as usize)
            .map_err(|_| "a Carbon hotkey callback is already installed".to_owned())?;
        let handler = *HANDLER.get_or_init(|| {
            // The event dispatcher target sees every Carbon event NSApplication
            // dequeues, so the handler fires whichever window or app is focused.
            let reference = unsafe {
                let target = GetEventDispatcherTarget();
                let event_type = EventTypeSpec {
                    event_class: u32::from_be_bytes(*b"keyb"),
                    event_kind: 5,
                };
                let mut reference = ptr::null_mut();
                let status = InstallEventHandler(
                    target,
                    Some(dispatch_hotkey),
                    1,
                    &event_type,
                    ptr::null_mut(),
                    &mut reference,
                );
                if status == 0 {
                    reference
                } else {
                    ptr::null_mut()
                }
            };
            reference as usize
        });
        if handler == 0 {
            return Err("could not install the Carbon hotkey handler".to_owned());
        }
        let mut reference = ptr::null_mut();
        let id = EventHotKeyID {
            signature: u32::from_be_bytes(*b"FLYC"),
            id: 1,
        };
        let status = unsafe {
            RegisterEventHotKey(
                chord.key_code,
                chord.modifiers,
                id,
                GetEventDispatcherTarget(),
                0,
                &mut reference,
            )
        };
        if status != 0 {
            return Err(format!(
                "RegisterEventHotKey failed with status {status} (-9878 means another app owns the chord)"
            ));
        }
        tracing::info!(
            key_code = chord.key_code,
            carbon_modifiers = chord.modifiers,
            "Carbon hotkey registered on the event dispatcher target"
        );
        Ok(Self { reference })
    }
}

impl Drop for CarbonHotKey {
    fn drop(&mut self) {
        unsafe { UnregisterEventHotKey(self.reference) };
    }
}

#[repr(C)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

type EventTargetRef = *mut c_void;
type EventHotKeyRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;

type EventHandlerProcPtr = extern "C" fn(EventHandlerCallRef, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetEventDispatcherTarget() -> EventTargetRef;
    fn InstallEventHandler(
        target: EventTargetRef,
        handler: Option<EventHandlerProcPtr>,
        count: usize,
        types: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut EventHandlerRef,
    ) -> i32;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        identifier: EventHotKeyID,
        target: EventTargetRef,
        options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> i32;
    fn UnregisterEventHotKey(reference: EventHotKeyRef) -> i32;
}

extern "C" fn dispatch_hotkey(
    _handler: EventHandlerCallRef,
    _event: *mut c_void,
    _user_data: *mut c_void,
) -> i32 {
    tracing::debug!("Carbon hotkey event received");
    if let Some(callback) = HOTKEY_CALLBACK.get() {
        // The callback pointer is installed once by CarbonHotKey::register.
        let callback: extern "C" fn() = unsafe { std::mem::transmute(*callback) };
        callback();
    }
    0
}

static HOTKEY_CALLBACK: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

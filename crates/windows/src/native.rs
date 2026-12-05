use std::{
    mem::size_of,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::Sender,
        Mutex, OnceLock,
    },
    thread,
    time::Duration,
};

use flycut_core::{bezel::Input, config::Config, history::Entry};
use flycut_render::{render_entry, BezelRenderer, EntryRender};
use flycut_ui::{tokens, Appearance, Platform, PlatformError, Theme};
use windows::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
        Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
            AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
            DIB_RGB_COLORS, HGDIOBJ,
        },
        System::{
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
                GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
                RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
            },
            LibraryLoader::GetModuleHandleW,
            Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, RegisterHotKey, SendInput, UnregisterHotKey, INPUT, INPUT_0,
                INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOD_ALT,
                MOD_CONTROL, MOD_SHIFT, MOD_WIN, VIRTUAL_KEY, VK_CONTROL, VK_V,
            },
            Shell::{
                Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
                NOTIFYICONDATAW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CallNextHookEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
                DestroyMenu, DispatchMessageW, GetCursorPos, GetSystemMetrics, LoadIconW,
                PeekMessageW, RegisterClassW, SetForegroundWindow, SetWindowPos, SetWindowsHookExW,
                ShowWindow, TrackPopupMenu, TranslateMessage, UnhookWindowsHookEx,
                UpdateLayeredWindow, HTTRANSPARENT, HWND_TOPMOST, IDI_APPLICATION, KBDLLHOOKSTRUCT,
                MF_STRING, MSG, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
                SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, TPM_RETURNCMD, ULW_ALPHA,
                WH_KEYBOARD_LL, WM_APP, WM_COMMAND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK,
                WM_NCHITTEST, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_EX_LAYERED,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
};

const WINDOW_CLASS: windows::core::PCWSTR = w!("FlycutNativeWindow");
const HOTKEY_ID: i32 = 0x4643;
static INPUT_SENDER: OnceLock<Mutex<Option<Sender<Input>>>> = OnceLock::new();
static TRAY_ACTIONS: OnceLock<Mutex<Option<Sender<WindowsTrayAction>>>> = OnceLock::new();
static TRAY_ENTRIES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static TRAY_DISPLAY_LEN: AtomicU32 = AtomicU32::new(40);

/// An action selected from the Windows notification-area history menu.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WindowsTrayAction {
    /// Paste the selected history entry.
    Paste(String),
    /// Remove every history entry.
    ClearHistory,
    /// Stop the daemon.
    Quit,
}

/// Notification-area icon whose menu exposes recent clipboard entries.
pub struct WindowsTray {
    hwnd: HWND,
}
impl WindowsTray {
    /// Register the Flycut icon and connect menu choices to the daemon.
    pub fn new(actions: Sender<WindowsTrayAction>) -> Result<Self, PlatformError> {
        let hwnd = unsafe { create_window(0, 0, 0, 0, None)? };
        let slot = TRAY_ACTIONS.get_or_init(|| Mutex::new(None));
        *slot
            .lock()
            .map_err(|_| error("Windows tray state poisoned"))? = Some(actions);
        let icon =
            unsafe { LoadIconW(None, IDI_APPLICATION).map_err(|_| error("loading tray icon"))? };
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP + 1,
            hIcon: icon,
            ..Default::default()
        };
        let tip: Vec<u16> = "Flycut clipboard history"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        data.szTip[..tip.len()].copy_from_slice(&tip);
        // SAFETY: data has the documented size and remains valid for the call.
        if unsafe { !Shell_NotifyIconW(NIM_ADD, &data).as_bool() } {
            return Err(error("registering Windows tray icon"));
        }
        Ok(Self { hwnd })
    }
    /// Replace the recent-entry menu snapshot.
    pub fn update_history(&self, entries: &[Entry], display_num: usize, display_len: usize) {
        let rows: Vec<String> = entries
            .iter()
            .take(display_num)
            .map(|entry| entry.text.clone())
            .collect();
        TRAY_DISPLAY_LEN.store(
            u32::try_from(display_len).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        if let Some(slot) = TRAY_ENTRIES.get() {
            if let Ok(mut current) = slot.lock() {
                *current = rows;
                return;
            }
        }
        let slot = TRAY_ENTRIES.get_or_init(|| Mutex::new(rows));
        if let Ok(mut current) = slot.lock() {
            *current = entries
                .iter()
                .take(display_num)
                .map(|entry| entry.text.clone())
                .collect();
        }
    }
}
impl Drop for WindowsTray {
    fn drop(&mut self) {
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        };
        // SAFETY: this identifies the icon registered by `new`.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }
}
fn truncate(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let visible: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{visible}…")
    } else {
        visible
    }
}

fn error(context: &str) -> PlatformError {
    PlatformError {
        message: context.to_owned(),
    }
}

/// Hidden message window subscribed to WM_CLIPBOARDUPDATE.
pub struct ClipboardListener {
    hwnd: HWND,
    sequence: u32,
}

/// A clipboard item read from the native Windows clipboard.
pub enum ClipboardPayload {
    /// Plain Unicode text.
    Text(String),
    /// PNG encoded bytes or the original CF_DIB payload.
    Image {
        /// MIME type corresponding to the clipboard format.
        mime: String,
        /// Original encoded payload.
        bytes: Vec<u8>,
    },
}

impl ClipboardListener {
    /// Register a hidden window with AddClipboardFormatListener.
    pub fn new() -> Result<Self, PlatformError> {
        unsafe {
            let hwnd = create_window(0, 0, 0, 0, None)?;
            AddClipboardFormatListener(hwnd)
                .map_err(|_| error("registering clipboard listener"))?;
            Ok(Self {
                hwnd,
                sequence: GetClipboardSequenceNumber(),
            })
        }
    }

    /// Drain pending messages and return text or an enabled PNG image.
    pub fn poll(
        &mut self,
        images_enabled: bool,
        mime_types: &str,
        max_bytes: usize,
    ) -> Result<Option<ClipboardPayload>, PlatformError> {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let sequence = GetClipboardSequenceNumber();
            if sequence == self.sequence {
                return Ok(None);
            }
            self.sequence = sequence;
            if clipboard_is_sensitive()? {
                return Ok(None);
            }
            if IsClipboardFormatAvailable(13).is_ok() {
                return read_clipboard_text().map(|text| Some(ClipboardPayload::Text(text)));
            }
            if images_enabled
                && (mime_types
                    .split(',')
                    .any(|allowed| allowed.trim().eq_ignore_ascii_case("image/png"))
                    || mime_types
                        .split(',')
                        .any(|allowed| allowed.trim().eq_ignore_ascii_case("image/bmp")))
            {
                let png_format = RegisterClipboardFormatW(w!("PNG"));
                if mime_types
                    .split(',')
                    .any(|allowed| allowed.trim().eq_ignore_ascii_case("image/png"))
                    && IsClipboardFormatAvailable(png_format).is_ok()
                {
                    let Some(bytes) = read_clipboard_image(png_format, max_bytes)? else {
                        return Ok(None);
                    };
                    return Ok(Some(ClipboardPayload::Image {
                        mime: "image/png".to_owned(),
                        bytes,
                    }));
                }
                if mime_types
                    .split(',')
                    .any(|allowed| allowed.trim().eq_ignore_ascii_case("image/bmp"))
                    && IsClipboardFormatAvailable(8).is_ok()
                {
                    let Some(bytes) = read_clipboard_image(8, max_bytes)? else {
                        return Ok(None);
                    };
                    return Ok(Some(ClipboardPayload::Image {
                        mime: "image/bmp".to_owned(),
                        bytes,
                    }));
                }
            }
            Ok(None)
        }
    }
}

impl Drop for ClipboardListener {
    fn drop(&mut self) {
        unsafe {
            let _ = RemoveClipboardFormatListener(self.hwnd);
        }
    }
}

unsafe fn clipboard_is_sensitive() -> Result<bool, PlatformError> {
    let excluded = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
    let can_include = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
    if IsClipboardFormatAvailable(excluded).is_ok() {
        return Ok(true);
    }
    if IsClipboardFormatAvailable(can_include).is_err() {
        return Ok(false);
    }
    OpenClipboard(None).map_err(|_| error("opening clipboard metadata"))?;
    let result = (|| {
        let handle =
            GetClipboardData(can_include).map_err(|_| error("reading clipboard metadata"))?;
        let pointer = GlobalLock(windows::Win32::Foundation::HGLOBAL(handle.0));
        if pointer.is_null() {
            return Err(error("locking clipboard metadata"));
        }
        let size = GlobalSize(windows::Win32::Foundation::HGLOBAL(handle.0));
        let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), size.min(4));
        let deny =
            bytes.first().is_some_and(|byte| *byte == b'0') || bytes.iter().all(|byte| *byte == 0);
        let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(handle.0));
        Ok(deny)
    })();
    let _ = CloseClipboard();
    result
}

unsafe fn read_clipboard_text() -> Result<String, PlatformError> {
    OpenClipboard(None).map_err(|_| error("opening clipboard text"))?;
    let result = (|| {
        let handle = GetClipboardData(13).map_err(|_| error("reading clipboard text"))?;
        let global = windows::Win32::Foundation::HGLOBAL(handle.0);
        let pointer = GlobalLock(global);
        if pointer.is_null() {
            return Err(error("locking clipboard text"));
        }
        let units = GlobalSize(global) / size_of::<u16>();
        let text = std::slice::from_raw_parts(pointer.cast::<u16>(), units);
        let length = text.iter().position(|unit| *unit == 0).unwrap_or(units);
        let owned = String::from_utf16_lossy(&text[..length]);
        let _ = GlobalUnlock(global);
        Ok(owned)
    })();
    let _ = CloseClipboard();
    result
}

unsafe fn read_clipboard_image(
    format: u32,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, PlatformError> {
    OpenClipboard(None).map_err(|_| error("opening clipboard image"))?;
    let result = (|| {
        let handle = GetClipboardData(format).map_err(|_| error("reading clipboard image"))?;
        let global = windows::Win32::Foundation::HGLOBAL(handle.0);
        let pointer = GlobalLock(global);
        if pointer.is_null() {
            return Err(error("locking clipboard image"));
        }
        let size = GlobalSize(global);
        if size > max_bytes {
            let _ = GlobalUnlock(global);
            return Ok(None);
        }
        let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(global);
        Ok(Some(bytes))
    })();
    let _ = CloseClipboard();
    result
}

/// Windowless global shortcut registration.
pub struct RegisteredHotkey;
impl RegisteredHotkey {
    /// Register a parsed shortcut using the thread's message queue.
    pub fn new(spec: &str) -> Result<Self, PlatformError> {
        let hotkey =
            crate::parse_hotkey(spec).ok_or_else(|| error("unsupported Windows hotkey"))?;
        let mut flags = 0;
        let bits = hotkey.modifiers.bits();
        if bits & 1 != 0 {
            flags |= MOD_CONTROL.0;
        }
        if bits & 2 != 0 {
            flags |= MOD_ALT.0;
        }
        if bits & 4 != 0 {
            flags |= MOD_SHIFT.0;
        }
        if bits & 8 != 0 {
            flags |= MOD_WIN.0;
        }
        unsafe {
            RegisterHotKey(
                None,
                HOTKEY_ID,
                windows::Win32::UI::Input::KeyboardAndMouse::HOT_KEY_MODIFIERS(flags),
                hotkey.virtual_key,
            )
            .map_err(|_| error("registering global hotkey"))?;
        }
        Ok(Self)
    }
    /// Drain the calling thread queue and report the registered hotkey.
    pub fn poll(&self) -> bool {
        unsafe {
            let mut msg = MSG::default();
            let mut fired = false;
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_HOTKEY
                    && msg.wParam.0 as i32 == HOTKEY_ID
                {
                    fired = true;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            fired
        }
    }
}
impl Drop for RegisteredHotkey {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterHotKey(None, HOTKEY_ID);
        }
    }
}

/// Low-level keyboard hook that forwards bezel inputs and modifier release.
pub struct KeyboardHook {
    handle: windows::Win32::UI::WindowsAndMessaging::HHOOK,
}
impl KeyboardHook {
    /// Install a hook on the current thread and forward recognized inputs.
    pub fn install(sender: Sender<Input>) -> Result<Self, PlatformError> {
        let slot = INPUT_SENDER.get_or_init(|| Mutex::new(None));
        *slot
            .lock()
            .map_err(|_| error("keyboard hook state poisoned"))? = Some(sender);
        let handle = unsafe {
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0)
                .map_err(|_| error("installing low-level keyboard hook"))?
        };
        Ok(Self { handle })
    }
}
impl Drop for KeyboardHook {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.handle);
        }
        if let Some(slot) = INPUT_SENDER.get() {
            if let Ok(mut sender) = slot.lock() {
                *sender = None;
            }
        }
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let key = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let message = wparam.0 as u32;
        let released = matches!(message, WM_KEYUP | WM_SYSKEYUP);
        let input = if released && matches!(key.vkCode, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C) {
            let mask = [0x10, 0x11, 0x12, 0x5B, 0x5C]
                .iter()
                .filter(|vk| GetAsyncKeyState(**vk) < 0)
                .count() as u32;
            crate::modifiers_released(mask)
        } else if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) {
            crate::input_for_key(key.vkCode, GetAsyncKeyState(0x10) < 0)
        } else {
            None
        };
        if let Some(input) = input {
            if let Some(slot) = INPUT_SENDER.get() {
                if let Ok(sender) = slot.lock() {
                    if let Some(sender) = sender.as_ref() {
                        let _ = sender.send(input);
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Native topmost bezel and clipboard paste adapter.
pub struct WindowsPlatform {
    hwnd: Option<HWND>,
    settle_delay: Duration,
    config: Config,
    renderer: BezelRenderer,
    current: Option<(Entry, usize, usize)>,
    observed_system: Option<(bool, u32)>,
}
impl WindowsPlatform {
    /// Refresh the bezel when Windows changes its accent or light appearance.
    #[must_use]
    pub fn refresh_system_theme(&mut self, theme: &Theme) -> bool {
        let Some(_hwnd) = self.hwnd else {
            return false;
        };
        let signature = (system_uses_light_theme(), system_accent());
        if self.observed_system == Some(signature) {
            return false;
        }
        self.observed_system = Some(signature);
        if let Some((entry, position, total)) = self.current.clone() {
            self.show_bezel(&entry, position, total, theme).is_ok()
        } else {
            false
        }
    }

    /// Whether a supported Windows modifier is currently depressed.
    #[must_use]
    pub fn modifiers_down(&self) -> bool {
        unsafe {
            [0x10, 0x11, 0x12, 0x5b, 0x5c]
                .iter()
                .any(|key| GetAsyncKeyState(*key) < 0)
        }
    }

    /// Write text to the Windows clipboard without synthesizing a paste chord.
    pub fn set_clipboard(&mut self, text: &str) -> Result<(), PlatformError> {
        write_clipboard(text)
    }

    /// Write PNG bytes using the registered Windows PNG clipboard format.
    pub fn set_image_clipboard(&mut self, mime: &str, bytes: &[u8]) -> Result<(), PlatformError> {
        let format = match mime {
            "image/png" => unsafe { RegisterClipboardFormatW(w!("PNG")) },
            "image/bmp" => 8,
            _ => {
                let format_name = windows::core::HSTRING::from(mime);
                unsafe { RegisterClipboardFormatW(windows::core::PCWSTR(format_name.as_ptr())) }
            }
        };
        write_clipboard_bytes(format, bytes)
    }

    /// Write original encoded bytes under a registered MIME clipboard format.
    pub fn set_representation_clipboard(
        &mut self,
        mime: &str,
        bytes: &[u8],
    ) -> Result<(), PlatformError> {
        let format_name = windows::core::HSTRING::from(mime);
        let format =
            unsafe { RegisterClipboardFormatW(windows::core::PCWSTR(format_name.as_ptr())) };
        if format == 0 {
            return Err(error("could not register clipboard representation format"));
        }
        write_clipboard_bytes(format, bytes)
    }

    /// Publish original file paths through the Windows CF_HDROP clipboard format.
    pub fn set_files_clipboard(&mut self, paths: &[String]) -> Result<(), PlatformError> {
        if paths.is_empty() {
            return Err(error("cannot paste an empty file list"));
        }
        let mut wide_paths = Vec::new();
        for path in paths {
            wide_paths.extend(path.encode_utf16());
            wide_paths.push(0);
        }
        wide_paths.push(0);
        let mut payload = Vec::with_capacity(20 + wide_paths.len() * 2);
        payload.extend_from_slice(&20_u32.to_le_bytes());
        payload.extend_from_slice(&0_i32.to_le_bytes());
        payload.extend_from_slice(&0_i32.to_le_bytes());
        payload.extend_from_slice(&0_u32.to_le_bytes());
        payload.extend_from_slice(&1_u32.to_le_bytes());
        for unit in wide_paths {
            payload.extend_from_slice(&unit.to_le_bytes());
        }
        write_clipboard_bytes(15, &payload)
    }

    /// Publish files and synthesize Ctrl+V after the configured settle delay.
    pub fn paste_files(&mut self, paths: &[String]) -> Result<(), PlatformError> {
        self.set_files_clipboard(paths)?;
        self.paste_current_clipboard()
    }

    /// Publish an image and synthesize Ctrl+V after the configured settle delay.
    pub fn paste_image(&mut self, mime: &str, bytes: &[u8]) -> Result<(), PlatformError> {
        self.set_image_clipboard(mime, bytes)?;
        thread::sleep(self.settle_delay);
        unsafe { send_ctrl_v() }
    }

    /// Wait for the target application and synthesize Ctrl+V for current clipboard contents.
    pub fn paste_current_clipboard(&mut self) -> Result<(), PlatformError> {
        thread::sleep(self.settle_delay);
        unsafe { send_ctrl_v() }
    }

    /// Create an adapter from the shared, typed application configuration.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        Self {
            hwnd: None,
            settle_delay: Duration::from_millis(config.paste.settle_delay_ms),
            config: config.clone(),
            renderer: BezelRenderer::new(),
            current: None,
            observed_system: None,
        }
    }
}
impl Platform for WindowsPlatform {
    fn show_bezel(
        &mut self,
        entry: &Entry,
        position: usize,
        total: usize,
        theme: &Theme,
    ) -> Result<(), PlatformError> {
        let light = system_uses_light_theme();
        let system_accent = system_accent();
        self.observed_system = Some((light, system_accent));
        self.current = Some((entry.clone(), position, total));
        let system_theme = Theme {
            appearance: if light {
                Appearance::Light
            } else {
                Appearance::Dark
            },
            accent: Some(format!("#{system_accent:06x}")),
            background: theme.background.clone(),
            foreground: theme.foreground.clone(),
            ..theme.clone()
        };
        let resolved = tokens::resolve(&system_theme, &self.config);
        let (width, height) = unsafe {
            (
                GetSystemMetrics(SM_CXSCREEN).max(1),
                GetSystemMetrics(SM_CYSCREEN).max(1),
            )
        };
        let rendered = render_entry(
            &mut self.renderer,
            &EntryRender {
                output: (width as u32, height as u32),
                scale: 1,
                entry,
                position,
                total,
                theme: &resolved,
                config: &self.config,
            },
        )
        .map_err(|error| PlatformError {
            message: format!("rendering Windows bezel: {error}"),
        })?;
        let hwnd = unsafe {
            match self.hwnd {
                Some(hwnd) => hwnd,
                None => {
                    let hwnd = create_window(width, height, 0, 0, None)?;
                    self.hwnd = Some(hwnd);
                    hwnd
                }
            }
        };
        update_layered_window(hwnd, &rendered.pixmap)?;
        // SAFETY: hwnd is owned by this platform instance and is still valid.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .map_err(|_| error("raising bezel"))?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }
    fn hide_bezel(&mut self) -> Result<(), PlatformError> {
        if let Some(hwnd) = self.hwnd {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        Ok(())
    }
    fn paste(&mut self, text: &str, chord: &str) -> Result<(), PlatformError> {
        if !chord.eq_ignore_ascii_case("CTRL V") {
            return Err(error("Windows paste currently supports CTRL V"));
        }
        self.set_clipboard(text)?;
        thread::sleep(self.settle_delay);
        unsafe { send_ctrl_v() }
    }
}

fn write_clipboard(text: &str) -> Result<(), PlatformError> {
    unsafe {
        OpenClipboard(None).map_err(|_| error("opening clipboard"))?;
        let result = (|| {
            EmptyClipboard().map_err(|_| error("clearing clipboard"))?;
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            wide.push(0);
            let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * size_of::<u16>())
                .map_err(|_| error("allocating clipboard text"))?;
            let pointer = GlobalLock(memory);
            if pointer.is_null() {
                return Err(error("locking clipboard text"));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer.cast::<u16>(), wide.len());
            let _ = GlobalUnlock(memory);
            if SetClipboardData(13, Some(windows::Win32::Foundation::HANDLE(memory.0))).is_err() {
                let _ = windows::Win32::Foundation::GlobalFree(Some(memory));
                return Err(error("setting clipboard text"));
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

fn write_clipboard_bytes(format: u32, bytes: &[u8]) -> Result<(), PlatformError> {
    unsafe {
        OpenClipboard(None).map_err(|_| error("opening clipboard"))?;
        let result = (|| {
            EmptyClipboard().map_err(|_| error("clearing clipboard"))?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len())
                .map_err(|_| error("allocating clipboard image"))?;
            let pointer = GlobalLock(memory);
            if pointer.is_null() {
                return Err(error("locking clipboard image"));
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast::<u8>(), bytes.len());
            let _ = GlobalUnlock(memory);
            if SetClipboardData(format, Some(windows::Win32::Foundation::HANDLE(memory.0))).is_err()
            {
                let _ = windows::Win32::Foundation::GlobalFree(Some(memory));
                return Err(error("setting clipboard image"));
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

unsafe fn send_ctrl_v() -> Result<(), PlatformError> {
    let key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: KEYBD_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        key(VK_CONTROL.0, 0),
        key(VK_V.0, 0),
        key(VK_V.0, KEYEVENTF_KEYUP.0),
        key(VK_CONTROL.0, KEYEVENTF_KEYUP.0),
    ];
    if SendInput(&inputs, size_of::<INPUT>() as i32) == inputs.len() as u32 {
        Ok(())
    } else {
        Err(error("sending Ctrl+V"))
    }
}

fn update_layered_window(hwnd: HWND, pixmap: &flycut_render::Pixmap) -> Result<(), PlatformError> {
    let width =
        i32::try_from(pixmap.width()).map_err(|_| error("bezel width exceeds Win32 limits"))?;
    let height =
        i32::try_from(pixmap.height()).map_err(|_| error("bezel height exceeds Win32 limits"))?;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: the source DC and DIB are created and released below; `bits` is only used
    // while the DIB remains alive, and the pixel slice length matches its dimensions.
    unsafe {
        let source_dc = CreateCompatibleDC(None);
        if source_dc.0.is_null() {
            return Err(error("creating layered bezel device context"));
        }
        let mut bits = std::ptr::null_mut();
        let bitmap =
            match CreateDIBSection(Some(source_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => bitmap,
                Err(_) => {
                    let _ = DeleteDC(source_dc);
                    return Err(error("allocating layered bezel bitmap"));
                }
            };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(source_dc);
            return Err(error("mapping layered bezel bitmap"));
        }
        let previous = SelectObject(source_dc, HGDIOBJ(bitmap.0));
        let byte_count = pixmap.data().len();
        let target = std::slice::from_raw_parts_mut(bits.cast::<u8>(), byte_count);
        let (source_pixels, _) = pixmap.data().as_chunks::<4>();
        let (target_pixels, _) = target.as_chunks_mut::<4>();
        for (src, dst) in source_pixels.iter().zip(target_pixels) {
            // tiny-skia stores premultiplied RGBA; a 32-bit DIB uses premultiplied BGRA.
            dst.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
        }
        let destination = POINT { x: 0, y: 0 };
        let source = POINT { x: 0, y: 0 };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let update = UpdateLayeredWindow(
            hwnd,
            None,
            Some(&destination),
            Some(&size),
            Some(source_dc),
            Some(&source),
            windows::Win32::Foundation::COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        let _ = SelectObject(source_dc, previous);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(source_dc);
        update.map_err(|_| error("blitting shared bezel pixels"))
    }
}

unsafe fn create_window(
    width: i32,
    height: i32,
    x: i32,
    y: i32,
    _theme: Option<&Theme>,
) -> Result<HWND, PlatformError> {
    let module = GetModuleHandleW(None).map_err(|_| error("getting module handle"))?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: windows::Win32::Foundation::HINSTANCE(module.0),
        lpszClassName: WINDOW_CLASS,
        ..Default::default()
    };
    RegisterClassW(&class);
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        WINDOW_CLASS,
        w!("Flycut"),
        WS_POPUP,
        x,
        y,
        width,
        height,
        None,
        None,
        Some(windows::Win32::Foundation::HINSTANCE(module.0)),
        None,
    )
    .map_err(|_| error("creating Windows window"))?;
    Ok(hwnd)
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_APP + 1
        && (lparam.0 as u32 == WM_RBUTTONUP || lparam.0 as u32 == WM_LBUTTONDBLCLK)
    {
        show_tray_menu(hwnd);
        return LRESULT(0);
    }
    if message == WM_COMMAND {
        let command = wparam.0 & 0xffff;
        if command > 0 {
            if let (Some(entries), Some(actions)) = (TRAY_ENTRIES.get(), TRAY_ACTIONS.get()) {
                if let (Ok(entries), Ok(actions)) = (entries.lock(), actions.lock()) {
                    if let Some(text) = entries.get(command - 1) {
                        if let Some(sender) = actions.as_ref() {
                            let _ = sender.send(WindowsTrayAction::Paste(text.clone()));
                        }
                    } else if command == entries.len() + 1 {
                        if let Some(sender) = actions.as_ref() {
                            let _ = sender.send(WindowsTrayAction::ClearHistory);
                        }
                    } else if command == entries.len() + 2 {
                        if let Some(sender) = actions.as_ref() {
                            let _ = sender.send(WindowsTrayAction::Quit);
                        }
                    }
                }
            }
        }
        return LRESULT(0);
    }
    if message == WM_COMMAND {
        let command = wparam.0 & 0xffff;
        if command > 0 {
            if let (Some(entries), Some(actions)) = (TRAY_ENTRIES.get(), TRAY_ACTIONS.get()) {
                if let (Ok(entries), Ok(actions)) = (entries.lock(), actions.lock()) {
                    if let Some(text) = entries.get(command - 1) {
                        if let Some(sender) = actions.as_ref() {
                            let _ = sender.send(WindowsTrayAction::Paste(text.clone()));
                        }
                    } else if command == entries.len() + 1 {
                        if let Some(sender) = actions.as_ref() {
                            let _ = sender.send(WindowsTrayAction::ClearHistory);
                        }
                    } else if command == entries.len() + 2 {
                        if let Some(sender) = actions.as_ref() {
                            let _ = sender.send(WindowsTrayAction::Quit);
                        }
                    }
                }
            }
        }
        return LRESULT(0);
    }
    if message == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    if let Some(rows) = TRAY_ENTRIES.get().and_then(|slot| slot.lock().ok()) {
        for (index, text) in rows.iter().enumerate() {
            let label = truncate(text, TRAY_DISPLAY_LEN.load(Ordering::Relaxed) as usize);
            let wide: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                index + 1,
                windows::core::PCWSTR(wide.as_ptr()),
            );
        }
    }
    let rows = TRAY_ENTRIES
        .get()
        .and_then(|slot| slot.lock().ok())
        .map_or(0, |rows| rows.len());
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        rows + 1,
        windows::core::w!("Clear history"),
    );
    let _ = AppendMenuW(menu, MF_STRING, rows + 2, windows::core::w!("Quit Flycut"));
    let mut point = windows::Win32::Foundation::POINT::default();
    let _ = GetCursorPos(&mut point);
    let _ = SetForegroundWindow(hwnd);
    let selected = TrackPopupMenu(menu, TPM_RETURNCMD, point.x, point.y, None, hwnd, None).0;
    if selected != 0 {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(hwnd),
            WM_COMMAND,
            WPARAM(selected as usize),
            LPARAM(0),
        );
    }
    let _ = DestroyMenu(menu);
}

fn system_accent() -> u32 {
    unsafe {
        let mut color = 0u32;
        let mut opaque = windows::core::BOOL(0);
        if windows::Win32::Graphics::Dwm::DwmGetColorizationColor(&mut color, &mut opaque).is_ok() {
            color & 0x00ffffff
        } else {
            0x00d77800
        }
    }
}
fn system_uses_light_theme() -> bool {
    unsafe {
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
        let mut value = 0u32;
        let mut size = size_of::<u32>() as u32;
        let result = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        );
        result.is_ok() && value != 0
    }
}

//! Wayland layer-shell bezel, CPU renderer, and keyboard translation.
//!
//! The caller owns SCTK's event queue and dispatch state. Create the surface with
//! [`LayerBezel::new`], handle its `LayerShellHandler::configure` callback, then
//! call [`LayerBezel::present`] with the configured output size and current view.
//! Keyboard events can be translated with [`input_for_keysym`] and
//! [`input_for_modifiers`], then passed to [`handle_input`].
//!
//! The renderer follows docs/design/visual.md: one entry, a header with the
//! entry type and "N of M", the history rail, the meta line and key hints,
//! drawn only with [`ResolvedTheme`] tokens.

use flycut_core::{
    bezel::{Bezel, Effect, Input},
    config::Config,
};
use flycut_ui::tokens::ResolvedTheme;
use smithay_client_toolkit::{
    compositor::{CompositorState, SurfaceData},
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceData,
        },
        WaylandSurface,
    },
    shm::slot::SlotPool,
};
use wayland_client::{
    protocol::{wl_output::WlOutput, wl_shm},
    QueueHandle,
};

/// A full-output layer-shell surface that renders a centered bezel.
#[derive(Debug)]
pub struct LayerBezel {
    /// SCTK layer surface. The application handles configure and close events.
    pub surface: LayerSurface,
}

impl LayerBezel {
    /// Create an overlay surface that requests exclusive keyboard focus.
    ///
    /// Anchor-to-all with a zero requested size lets the compositor size the
    /// surface to `output` (or the compositor's choice, normally the focused
    /// output). The renderer centers the smaller panel inside it.
    pub fn new<State>(
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        qh: &QueueHandle<State>,
        output: Option<&WlOutput>,
    ) -> Self
    where
        State: wayland_client::Dispatch<
            wayland_client::protocol::wl_surface::WlSurface,
            SurfaceData<()>,
        > + wayland_client::Dispatch<
            smithay_client_toolkit::reexports::protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
            LayerSurfaceData,
        > + LayerShellHandler
            + 'static,
{
        let surface = compositor.create_surface(qh);
        let layer = layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some("flycut-rs-bezel"),
            output,
        );
        layer.set_anchor(Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.commit();
        Self { surface: layer }
    }

    /// Render and attach the bezel after the compositor's configure event.
    ///
    /// `output_size` is the configured logical size; `scale` is the integer
    /// buffer scale of the output the surface is on.
    ///
    /// # Errors
    /// Returns an error when rendering or buffer allocation fails.
    // Each argument is an independent input of one frame; bundling them would only rename them.
    #[allow(clippy::too_many_arguments)]
    pub fn present(
        &self,
        pool: &mut SlotPool,
        renderer: &mut BezelRenderer,
        output_size: (u32, u32),
        scale: u32,
        view: &BezelView<'_>,
        theme: &ResolvedTheme,
        config: &Config,
    ) -> Result<BezelLayout, Box<dyn std::error::Error + Send + Sync>> {
        let rendered = renderer.render(output_size, scale, view, theme, config)?;
        let width = i32::try_from(rendered.pixmap.width())?;
        let height = i32::try_from(rendered.pixmap.height())?;
        let stride = width.checked_mul(4).ok_or("bezel buffer stride overflow")?;
        let (buffer, canvas) =
            pool.create_buffer(width, height, stride, wl_shm::Format::Argb8888)?;
        let (source_pixels, _) = rendered.pixmap.data().as_chunks::<4>();
        let (target_pixels, _) = canvas.as_chunks_mut::<4>();
        for (src, dst) in source_pixels.iter().zip(target_pixels) {
            // tiny-skia stores premultiplied RGBA; wl_shm ARGB8888 is native-endian BGRA on Linux.
            dst.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
        }
        let wl_surface = self.surface.wl_surface();
        wl_surface.set_buffer_scale(i32::try_from(rendered.layout.scale)?);
        self.surface.attach(Some(buffer.wl_buffer()), 0, 0);
        wl_surface.damage_buffer(0, 0, width, height);
        self.surface.commit();
        Ok(rendered.layout)
    }
}

pub use flycut_render::{
    panel_origin, panel_width, BezelLayout, BezelRenderer, BezelView, RenderedBezel,
};

/// Return the action for a keysym and current Shift state.
///
/// Keysyms use the XKB keysym numeric values delivered by `wl_keyboard`.
#[must_use]
pub const fn input_for_keysym(keysym: u32, shift: bool) -> Option<Input> {
    match keysym {
        0x76 | 0x56 if !shift => Some(Input::Older), // v / V
        0x76 | 0x56 => Some(Input::Newer),
        0xff52 => Some(Input::Newer), // Up
        0xff54 => Some(Input::Older), // Down
        0xff50 => Some(Input::Home),
        0xff57 => Some(Input::End),
        0xffff => Some(Input::Delete),
        0xff1b => Some(Input::Cancel),
        0xff0d | 0xff8d => Some(Input::Commit), // Return / keypad Enter
        0x30..=0x39 => Some(Input::Number(if keysym == 0x30 {
            10
        } else {
            (keysym - 0x30) as usize
        })),
        _ => None,
    }
}

/// Translate an XKB keysym through configured key bindings.
#[must_use]
pub fn input_for_keysym_with_bindings(
    keysym: u32,
    shift: bool,
    hotkey_holds_shift: bool,
    bindings: &flycut_core::config::KeysConfig,
) -> Option<Input> {
    if (0x30..=0x39).contains(&keysym) {
        return Some(Input::Number(if keysym == 0x30 {
            10
        } else {
            (keysym - 0x30) as usize
        }));
    }
    let logical = match keysym {
        0x6a | 0x4a => "J",
        0x6b | 0x4b => "K",
        0x76 | 0x56 => "V",
        0xff52 => "UP",
        0xff54 => "DOWN",
        0xff51 => "LEFT",
        0xff53 => "RIGHT",
        0xff50 => "HOME",
        0xff57 => "END",
        0xffff => "DELETE",
        0xff08 => "BACKSPACE",
        0xff1b => "ESCAPE",
        0xff0d | 0xff8d => "ENTER",
        0xff55 => "PAGEUP",
        0xff56 => "PAGEDOWN",
        _ => return None,
    };
    flycut_core::key_bindings::KeyBindings::new(bindings).input(logical, shift, hotkey_holds_shift)
}

/// Translate depressed xkb modifier bits to the core release event.
#[must_use]
pub const fn input_for_modifiers(depressed: u32) -> Option<Input> {
    if depressed == 0 {
        Some(Input::ModifiersReleased)
    } else {
        None
    }
}

/// Apply a translated input to the core bezel and return its action to the caller.
#[must_use]
pub fn handle_input(bezel: &mut Bezel, input: Input, item_count: usize) -> Effect {
    bezel.input(input, item_count)
}

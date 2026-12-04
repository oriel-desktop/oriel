//! Protocol semantics: one module per protocol area, each implementing the
//! generated `Requests` traits for [`State`](crate::state::State).

pub mod background_effect;
pub mod color_management;
pub mod color_representation;
pub mod commit_timing;
pub mod compositor;
pub mod cursor_shape;
pub mod data_control;
pub mod data_device;
pub mod dmabuf;
pub mod drm_syncobj;
pub mod fifo;
pub mod foreign_toplevel;
pub mod fractional_scale;
pub mod gamma_control;
pub mod idle_inhibit;
pub mod idle_notify;
pub mod image_capture;
pub mod input_method;
pub mod layer_shell;
pub mod output;
pub mod ping;
pub mod pointer_constraints;
pub mod pointer_gestures;
pub mod presentation;
pub mod primary_selection;
pub mod seat;
pub mod security_context;
pub mod selection;
pub mod session_lock;
pub mod shm;
pub mod shortcuts_inhibit;
pub mod single_pixel_buffer;
pub mod surface_effect;
pub mod system_bell;
pub mod tablet;
pub mod tearing_control;
pub mod text_input;
pub mod toplevel_drag;
pub mod toplevel_export;
pub mod toplevel_icon;
pub mod toplevel_management;
pub mod toplevel_tag;
pub mod viewporter;
pub mod workspace;
pub mod xdg_activation;
pub mod xdg_decoration;
pub mod xdg_dialog;
pub mod xdg_foreign;
pub mod xdg_popup;
pub mod xdg_shell;

use protocols::color_management_v1::WpColorManagerV1;
use protocols::color_representation_v1::WpColorRepresentationManagerV1;
use protocols::commit_timing_v1::WpCommitTimingManagerV1;
use protocols::cursor_shape_v1::WpCursorShapeManagerV1;
use protocols::ext_background_effect_v1::ExtBackgroundEffectManagerV1;
use protocols::ext_data_control_v1::ExtDataControlManagerV1;
use protocols::ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1;
use protocols::ext_idle_notify_v1::ExtIdleNotifierV1;
use protocols::ext_image_capture_source_v1::{
    ExtForeignToplevelImageCaptureSourceManagerV1, ExtOutputImageCaptureSourceManagerV1,
};
use protocols::ext_image_copy_capture_v1::ExtImageCopyCaptureManagerV1;
use protocols::ext_session_lock_v1::ExtSessionLockManagerV1;
use protocols::ext_workspace_v1::ExtWorkspaceManagerV1;
use protocols::fifo_v1::WpFifoManagerV1;
use protocols::fractional_scale_v1::WpFractionalScaleManagerV1;
use protocols::hyprland_toplevel_export_v1::HyprlandToplevelExportManagerV1;
use protocols::idle_inhibit_v1::ZwpIdleInhibitManagerV1;
use protocols::input_method_v2::ZwpInputMethodManagerV2;
use protocols::keyboard_shortcuts_inhibit_v1::ZwpKeyboardShortcutsInhibitManagerV1;
use protocols::linux_dmabuf::ZwpLinuxDmabufV1;
use protocols::linux_drm_syncobj_v1::WpLinuxDrmSyncobjManagerV1;
use protocols::oriel_surface_effect_v1::OrielSurfaceEffectManagerV1;
use protocols::pointer_constraints_v1::ZwpPointerConstraintsV1;
use protocols::pointer_gestures_v1::ZwpPointerGesturesV1;
use protocols::presentation_time::WpPresentation;
use protocols::primary_selection_v1::ZwpPrimarySelectionDeviceManagerV1;
use protocols::relative_pointer_v1::ZwpRelativePointerManagerV1;
use protocols::security_context_v1::WpSecurityContextManagerV1;
use protocols::single_pixel_buffer_v1::WpSinglePixelBufferManagerV1;
use protocols::tablet_v2::ZwpTabletManagerV2;
use protocols::tearing_control_v1::WpTearingControlManagerV1;
use protocols::text_input_v3::ZwpTextInputManagerV3;
use protocols::viewporter::WpViewporter;
use protocols::virtual_keyboard_v1::ZwpVirtualKeyboardManagerV1;
use protocols::wayland::{WlCompositor, WlDataDeviceManager, WlSeat, WlShm, WlSubcompositor};
use protocols::wlr_foreign_toplevel_management_v1::ZwlrForeignToplevelManagerV1;
use protocols::wlr_gamma_control_v1::ZwlrGammaControlManagerV1;
use protocols::wlr_layer_shell_v1::ZwlrLayerShellV1;
use protocols::xdg_activation_v1::XdgActivationV1;
use protocols::xdg_decoration::ZxdgDecorationManagerV1;
use protocols::xdg_dialog_v1::XdgWmDialogV1;
use protocols::xdg_foreign_v1::{ZxdgExporterV1, ZxdgImporterV1};
use protocols::xdg_foreign_v2::{ZxdgExporterV2, ZxdgImporterV2};
use protocols::xdg_output_v1::ZxdgOutputManagerV1;
use protocols::xdg_shell::XdgWmBase;
use protocols::xdg_system_bell_v1::XdgSystemBellV1;
use protocols::xdg_toplevel_drag_v1::XdgToplevelDragManagerV1;
use protocols::xdg_toplevel_icon_v1::XdgToplevelIconManagerV1;
use protocols::xdg_toplevel_tag_v1::XdgToplevelTagManagerV1;
use rustix::time::{ClockId, clock_gettime};
use wire::{Server, Trust};

use crate::state::State;

/// The time as events carry it: the seconds in two halves, and the
/// nanoseconds.
fn now() -> (u32, u32, u32) {
    let now = clock_gettime(ClockId::Monotonic);
    let seconds = now.tv_sec as u64;
    ((seconds >> 32) as u32, seconds as u32, now.tv_nsec as u32)
}

/// Puts up the globals clients bind to, each at the newest version that is
/// implemented here; the one for dmabufs only when they can be imported,
/// and the one for explicit synchronisation only when it can be done.
///
/// Some are privileged: they let a program see or take what is not its
/// own (the screen, other windows, the clipboard, the keys), act as the
/// desktop itself (layers, the lock, gamma), or pass for something else
/// (sandboxes). Those are kept from the programs in a sandbox, which
/// are to ask for what they may have of them through the desktop portal.
pub fn advertise(server: &Server<State>, dmabuf: bool, syncobj: bool) {
    macro_rules! globals {
        ($trust:ident: $($interface:ty = $version:literal,)*) => {
            $(server.add_global_for::<$interface>($version, Trust::$trust);)*
        };
    }
    globals! { Sandboxed:
        WlCompositor = 6,
        WlSubcompositor = 1,
        WlShm = 1,
        XdgWmBase = 7,
        WlSeat = 8,
        ZxdgDecorationManagerV1 = 1,
        WlDataDeviceManager = 3,
        ZwpTextInputManagerV3 = 1,
        WpCursorShapeManagerV1 = 2,
        ZxdgOutputManagerV1 = 3,
        WpViewporter = 1,
        WpFractionalScaleManagerV1 = 1,
        WpPresentation = 2,
        WpColorManagerV1 = 1,
        WpColorRepresentationManagerV1 = 1,
        ExtBackgroundEffectManagerV1 = 1,
        OrielSurfaceEffectManagerV1 = 1,
        ZwpIdleInhibitManagerV1 = 1,
        ExtIdleNotifierV1 = 2,
        WpSinglePixelBufferManagerV1 = 1,
        XdgActivationV1 = 1,
        ZxdgExporterV1 = 1,
        ZxdgImporterV1 = 1,
        ZxdgExporterV2 = 1,
        ZxdgImporterV2 = 1,
        XdgWmDialogV1 = 1,
        XdgToplevelIconManagerV1 = 1,
        XdgToplevelDragManagerV1 = 1,
        XdgToplevelTagManagerV1 = 1,
        XdgSystemBellV1 = 1,
        ZwpPrimarySelectionDeviceManagerV1 = 1,
        ZwpRelativePointerManagerV1 = 1,
        ZwpTabletManagerV2 = 2,
        ZwpPointerConstraintsV1 = 1,
        ZwpPointerGesturesV1 = 3,
        WpTearingControlManagerV1 = 1,
        WpFifoManagerV1 = 1,
        WpCommitTimingManagerV1 = 1,
    }
    globals! { Full:
        ZwpInputMethodManagerV2 = 1,
        ZwpVirtualKeyboardManagerV1 = 1,
        ZwpKeyboardShortcutsInhibitManagerV1 = 1,
        ExtForeignToplevelImageCaptureSourceManagerV1 = 1,
        HyprlandToplevelExportManagerV1 = 2,
        ExtForeignToplevelListV1 = 1,
        ZwlrForeignToplevelManagerV1 = 3,
        ExtWorkspaceManagerV1 = 1,
        ZwlrLayerShellV1 = 5,
        ExtSessionLockManagerV1 = 1,
        ZwlrGammaControlManagerV1 = 1,
        ExtDataControlManagerV1 = 1,
        WpSecurityContextManagerV1 = 1,
        ExtOutputImageCaptureSourceManagerV1 = 1,
        ExtImageCopyCaptureManagerV1 = 1,
    }
    if dmabuf {
        server.add_global::<ZwpLinuxDmabufV1>(6);
    }
    if dmabuf && syncobj {
        server.add_global::<WpLinuxDrmSyncobjManagerV1>(1);
    }
}

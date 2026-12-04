//! Protocol bindings for both ends of a connection, generated at build time
//! by `scanner` from the XML files under `protocols/`. Without the `server`
//! feature (on by default) only the client side is there.

/// The core protocol (`wayland.xml`).
pub mod wayland {
    include!(concat!(env!("OUT_DIR"), "/wayland.rs"));
}

/// `xdg-shell.xml`: desktop windows and popups.
pub mod xdg_shell {
    include!(concat!(env!("OUT_DIR"), "/xdg_shell.rs"));
}

/// `xdg-decoration.xml`: who draws the title bar.
pub mod xdg_decoration {
    include!(concat!(env!("OUT_DIR"), "/xdg_decoration.rs"));
}

/// `linux-dmabuf.xml`: buffers that live on the GPU.
pub mod linux_dmabuf {
    include!(concat!(env!("OUT_DIR"), "/linux_dmabuf.rs"));
}

/// `linux-drm-syncobj-v1.xml`: a buffer said to be ready once a point on
/// a DRM timeline is reached, and to be given back by another.
pub mod linux_drm_syncobj_v1 {
    include!(concat!(env!("OUT_DIR"), "/linux_drm_syncobj_v1.rs"));
}

/// `text-input-v3.xml`: text entered through an input method.
pub mod text_input_v3 {
    include!(concat!(env!("OUT_DIR"), "/text_input_v3.rs"));
}

/// `input-method-v2.xml`: the program that composes text entered through
/// `text-input-v3`.
pub mod input_method_v2 {
    include!(concat!(env!("OUT_DIR"), "/input_method_v2.rs"));
}

/// `virtual-keyboard-v1.xml`: keys pressed by a program.
pub mod virtual_keyboard_v1 {
    include!(concat!(env!("OUT_DIR"), "/virtual_keyboard_v1.rs"));
}

/// `xdg-toplevel-drag-v1.xml`: a window that goes along with a drag.
pub mod xdg_toplevel_drag_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_toplevel_drag_v1.rs"));
}

/// `tablet-v2.xml`: drawing tablets, their tools and their pads.
pub mod tablet_v2 {
    include!(concat!(env!("OUT_DIR"), "/tablet_v2.rs"));
}

/// `cursor-shape-v1.xml`: cursors asked for by name and drawn by the
/// compositor.
pub mod cursor_shape_v1 {
    include!(concat!(env!("OUT_DIR"), "/cursor_shape_v1.rs"));
}

/// `ext-foreign-toplevel-list-v1.xml`: the windows there are, for programs
/// that list them.
pub mod ext_foreign_toplevel_list_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_foreign_toplevel_list_v1.rs"));
}

/// `ext-image-capture-source-v1.xml`: the things whose picture can be
/// captured.
pub mod ext_image_capture_source_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_image_capture_source_v1.rs"));
}

/// `ext-image-copy-capture-v1.xml`: capturing such a thing by having it
/// copied into buffers of one's own.
pub mod ext_image_copy_capture_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_image_copy_capture_v1.rs"));
}

/// `xdg-output-v1.xml`: where an output is among the others and how
/// large it is in logical pixels.
pub mod xdg_output_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_output_v1.rs"));
}

/// `viewporter.xml`: showing a part of a buffer, at a size of one's
/// choosing.
pub mod viewporter {
    include!(concat!(env!("OUT_DIR"), "/viewporter.rs"));
}

/// `fractional-scale-v1.xml`: the scale a surface would best be drawn
/// at, where that is no whole number.
pub mod fractional_scale_v1 {
    include!(concat!(env!("OUT_DIR"), "/fractional_scale_v1.rs"));
}

/// `presentation-time.xml`: when what a client drew came to be on the
/// screen.
pub mod presentation_time {
    include!(concat!(env!("OUT_DIR"), "/presentation_time.rs"));
}

/// `color-management-v1.xml`: what the colours of a surface's pictures
/// mean, and what an output would best be given.
pub mod color_management_v1 {
    include!(concat!(env!("OUT_DIR"), "/color_management_v1.rs"));
}

/// `color-representation-v1.xml`: how red, green and blue are had from
/// the numbers in a surface's buffers, which may be those of video.
pub mod color_representation_v1 {
    include!(concat!(env!("OUT_DIR"), "/color_representation_v1.rs"));
}

/// `ext-background-effect-v1.xml`: what is behind a part of a surface
/// shown blurred.
pub mod ext_background_effect_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_background_effect_v1.rs"));
}

/// `keyboard-shortcuts-inhibit-unstable-v1.xml`: the keys the compositor
/// keeps for itself, for a surface that asks for them.
pub mod keyboard_shortcuts_inhibit_v1 {
    include!(concat!(
        env!("OUT_DIR"),
        "/keyboard_shortcuts_inhibit_v1.rs"
    ));
}

/// `idle-inhibit-v1.xml`: keeping the screen from locking and going dark
/// while a surface is to be seen.
pub mod idle_inhibit_v1 {
    include!(concat!(env!("OUT_DIR"), "/idle_inhibit_v1.rs"));
}

/// `wlr-layer-shell-unstable-v1.xml`: surfaces that are part of the
/// desktop itself, such as bars, docks and what shows over everything,
/// each in a layer and against edges of an output.
pub mod wlr_layer_shell_v1 {
    include!(concat!(env!("OUT_DIR"), "/wlr_layer_shell_v1.rs"));
}

/// `ext-session-lock-v1.xml`: a client that keeps everyone out of the
/// session until whoever is there has shown that it is theirs.
pub mod ext_session_lock_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_session_lock_v1.rs"));
}

/// `ext-idle-notify-v1.xml`: telling a client that the user has done
/// nothing for a while, and that they are back.
pub mod ext_idle_notify_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_idle_notify_v1.rs"));
}

/// `wlr-foreign-toplevel-management-unstable-v1.xml`: the windows there
/// are, with what state each is in, and doing to them what a task bar
/// does.
pub mod wlr_foreign_toplevel_management_v1 {
    include!(concat!(
        env!("OUT_DIR"),
        "/wlr_foreign_toplevel_management_v1.rs"
    ));
}

/// `ext-workspace-v1.xml`: the workspaces there are and which of them
/// show, and turning to one.
pub mod ext_workspace_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_workspace_v1.rs"));
}

/// `wlr-gamma-control-unstable-v1.xml`: the gamma table of an output,
/// set by a program that makes the screen warmer at night, say.
pub mod wlr_gamma_control_v1 {
    include!(concat!(env!("OUT_DIR"), "/wlr_gamma_control_v1.rs"));
}

/// `single-pixel-buffer-v1.xml`: buffers of one pixel of a colour, which
/// take no memory to share.
pub mod single_pixel_buffer_v1 {
    include!(concat!(env!("OUT_DIR"), "/single_pixel_buffer_v1.rs"));
}

/// `xdg-activation-v1.xml`: a program that the user is with letting a
/// window of another have the focus.
pub mod xdg_activation_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_activation_v1.rs"));
}

/// `xdg-foreign-unstable-v1.xml`: a window of one program taken as the
/// parent of a window of another, as a portal does for its dialogs.
pub mod xdg_foreign_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_foreign_v1.rs"));
}

/// `xdg-foreign-unstable-v2.xml`: the same, under names that say it is
/// about toplevels.
pub mod xdg_foreign_v2 {
    include!(concat!(env!("OUT_DIR"), "/xdg_foreign_v2.rs"));
}

/// `xdg-dialog-v1.xml`: a window that is a dialog of its parent, and
/// whether the parent can be used while it is there.
pub mod xdg_dialog_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_dialog_v1.rs"));
}

/// `xdg-toplevel-icon-v1.xml`: the icon a window gives itself, by name
/// or as pixels.
pub mod xdg_toplevel_icon_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_toplevel_icon_v1.rs"));
}

/// `xdg-toplevel-tag-v1.xml`: which of its program's windows a window is,
/// the same from one run to the next.
pub mod xdg_toplevel_tag_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_toplevel_tag_v1.rs"));
}

/// `xdg-system-bell-v1.xml`: a program rings the bell.
pub mod xdg_system_bell_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_system_bell_v1.rs"));
}

/// `primary-selection-v1.xml`: what was last selected, which the middle
/// button pastes.
pub mod primary_selection_v1 {
    include!(concat!(env!("OUT_DIR"), "/primary_selection_v1.rs"));
}

/// `ext-data-control-v1.xml`: reading and setting the clipboard and the
/// primary selection without having the focus, as a clipboard manager
/// does.
pub mod ext_data_control_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_data_control_v1.rs"));
}

/// `relative-pointer-v1.xml`: how far the pointer was moved, whether or
/// not it went anywhere.
pub mod relative_pointer_v1 {
    include!(concat!(env!("OUT_DIR"), "/relative_pointer_v1.rs"));
}

/// `pointer-gestures-unstable-v1.xml`: fingers swiping, pinching or
/// resting together on a touchpad.
pub mod pointer_gestures_v1 {
    include!(concat!(env!("OUT_DIR"), "/pointer_gestures_v1.rs"));
}

/// `pointer-constraints-v1.xml`: keeping the pointer where it is or
/// within a part of a surface.
pub mod pointer_constraints_v1 {
    include!(concat!(env!("OUT_DIR"), "/pointer_constraints_v1.rs"));
}

/// `security-context-v1.xml`: a sandbox saying which program it is that
/// connects through a socket of its own.
pub mod security_context_v1 {
    include!(concat!(env!("OUT_DIR"), "/security_context_v1.rs"));
}

/// `tearing-control-v1.xml`: a surface saying that what it shows had
/// better be on the screen at once than wait for the next refresh.
pub mod tearing_control_v1 {
    include!(concat!(env!("OUT_DIR"), "/tearing_control_v1.rs"));
}

/// `fifo-v1.xml`: a surface saying that a commit is to wait until what
/// an earlier one showed has been on the screen for a refresh.
pub mod fifo_v1 {
    include!(concat!(env!("OUT_DIR"), "/fifo_v1.rs"));
}

/// `commit-timing-v1.xml`: a surface saying that what a commit shows is
/// to be on the screen no sooner than a given time.
pub mod commit_timing_v1 {
    include!(concat!(env!("OUT_DIR"), "/commit_timing_v1.rs"));
}

/// `hyprland-toplevel-export-v1.xml`: what one window shows, copied
/// into a buffer of one's own a frame at a time.
pub mod hyprland_toplevel_export_v1 {
    include!(concat!(env!("OUT_DIR"), "/hyprland_toplevel_export_v1.rs"));
}

/// `oriel-surface-effect-v1.xml`: oriel's own, a layer surface or a popup
/// saying which of the compositor's effects it comes and goes in, and
/// whether a layer surface glides when it moves.
pub mod oriel_surface_effect_v1 {
    include!(concat!(env!("OUT_DIR"), "/oriel_surface_effect_v1.rs"));
}

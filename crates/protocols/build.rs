use std::path::PathBuf;
use std::{env, fs};

/// Protocol files under `protocols/` at the workspace root, each with the
/// module of this crate its code is included in. They may refer to each
/// other's interfaces.
const PROTOCOLS: &[(&str, &str)] = &[
    ("wayland", "wayland"),
    ("xdg-shell", "xdg_shell"),
    ("xdg-decoration", "xdg_decoration"),
    ("linux-dmabuf", "linux_dmabuf"),
    ("linux-drm-syncobj-v1", "linux_drm_syncobj_v1"),
    ("text-input-v3", "text_input_v3"),
    ("input-method-v2", "input_method_v2"),
    ("virtual-keyboard-v1", "virtual_keyboard_v1"),
    ("tablet-v2", "tablet_v2"),
    ("cursor-shape-v1", "cursor_shape_v1"),
    ("xdg-output-v1", "xdg_output_v1"),
    ("viewporter", "viewporter"),
    ("fractional-scale-v1", "fractional_scale_v1"),
    ("presentation-time", "presentation_time"),
    (
        "ext-foreign-toplevel-list-v1",
        "ext_foreign_toplevel_list_v1",
    ),
    ("ext-image-capture-source-v1", "ext_image_capture_source_v1"),
    ("ext-image-copy-capture-v1", "ext_image_copy_capture_v1"),
    ("color-management-v1", "color_management_v1"),
    ("color-representation-v1", "color_representation_v1"),
    ("ext-background-effect-v1", "ext_background_effect_v1"),
    ("idle-inhibit-v1", "idle_inhibit_v1"),
    (
        "keyboard-shortcuts-inhibit-unstable-v1",
        "keyboard_shortcuts_inhibit_v1",
    ),
    ("wlr-layer-shell-unstable-v1", "wlr_layer_shell_v1"),
    ("ext-session-lock-v1", "ext_session_lock_v1"),
    ("ext-idle-notify-v1", "ext_idle_notify_v1"),
    (
        "wlr-foreign-toplevel-management-unstable-v1",
        "wlr_foreign_toplevel_management_v1",
    ),
    ("ext-workspace-v1", "ext_workspace_v1"),
    ("wlr-gamma-control-unstable-v1", "wlr_gamma_control_v1"),
    ("single-pixel-buffer-v1", "single_pixel_buffer_v1"),
    ("xdg-activation-v1", "xdg_activation_v1"),
    ("xdg-foreign-unstable-v1", "xdg_foreign_v1"),
    ("xdg-foreign-unstable-v2", "xdg_foreign_v2"),
    ("xdg-dialog-v1", "xdg_dialog_v1"),
    ("xdg-toplevel-icon-v1", "xdg_toplevel_icon_v1"),
    ("xdg-toplevel-drag-v1", "xdg_toplevel_drag_v1"),
    ("xdg-toplevel-tag-v1", "xdg_toplevel_tag_v1"),
    ("xdg-system-bell-v1", "xdg_system_bell_v1"),
    ("primary-selection-v1", "primary_selection_v1"),
    ("ext-data-control-v1", "ext_data_control_v1"),
    ("relative-pointer-v1", "relative_pointer_v1"),
    ("pointer-constraints-v1", "pointer_constraints_v1"),
    ("pointer-gestures-unstable-v1", "pointer_gestures_v1"),
    ("security-context-v1", "security_context_v1"),
    ("tearing-control-v1", "tearing_control_v1"),
    ("fifo-v1", "fifo_v1"),
    ("commit-timing-v1", "commit_timing_v1"),
    ("hyprland-toplevel-export-v1", "hyprland_toplevel_export_v1"),
    ("oriel-surface-effect-v1", "oriel_surface_effect_v1"),
];

/// A made-up protocol that only the tests include.
const TEST_PROTOCOL: &str = "tests/oriel_test.xml";

fn read(path: &str) -> String {
    println!("cargo:rerun-if-changed={path}");
    fs::read_to_string(path).unwrap_or_else(|err| panic!("{path}: {err}"))
}

fn main() {
    // What is generated changes with the table above too, not only with
    // the files it names.
    println!("cargo:rerun-if-changed=build.rs");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let xml: Vec<String> = PROTOCOLS
        .iter()
        .map(|(file, _)| read(&format!("../../protocols/{file}.xml")))
        .collect();
    let sources: Vec<(&str, &str)> = PROTOCOLS
        .iter()
        .zip(&xml)
        .map(|((_, module), xml)| (*module, xml.as_str()))
        .collect();
    let generated = match env::var_os("CARGO_FEATURE_SERVER") {
        Some(_) => scanner::generate_all(&sources),
        None => scanner::generate_client(&sources),
    };
    let generated = generated.unwrap_or_else(|err| panic!("{err}"));
    for ((module, _), code) in sources.iter().zip(generated) {
        fs::write(out_dir.join(format!("{module}.rs")), code).unwrap();
    }

    let code = scanner::generate(&read(TEST_PROTOCOL)).unwrap_or_else(|err| panic!("{err}"));
    fs::write(out_dir.join("oriel_test.rs"), code).unwrap();
}

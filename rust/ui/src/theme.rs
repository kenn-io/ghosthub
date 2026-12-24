//! Every color the app draws outside the terminal grid.
//!
//! Views pick a color by its role, never by value, so a role looks the same
//! everywhere. Terminal content and theme previews keep their own palettes.

use gpui::Rgba;

/// A `0xRRGGBB` color covering `percent` of what is behind it.
const fn tint(value: u32, percent: u8) -> Rgba {
    let [_, red, green, blue] = value.to_be_bytes();
    Rgba {
        r: red as f32 / 255.0,
        g: green as f32 / 255.0,
        b: blue as f32 / 255.0,
        a: percent as f32 / 100.0,
    }
}

const fn solid(value: u32) -> Rgba {
    tint(value, 100)
}

const WHITE: u32 = 0xff_ffff;
const BLUE: u32 = 0x5b_9dff;
const YELLOW: u32 = 0xe8_b04b;
const RED: u32 = 0xf0_747c;

// Surfaces, back to front.
/// Window background, title bar, and sidebar.
pub(crate) const CHROME: Rgba = solid(0x10_1114);
/// Areas set into a floating surface, such as the Settings pane list.
pub(crate) const PANEL: Rgba = solid(0x17_181c);
/// Dialogs, menus, and the palette.
pub(crate) const RAISED: Rgba = solid(0x1c_1e23);
/// Text inputs and lists sunk into a surface.
pub(crate) const FIELD: Rgba = solid(0x12_1317);
/// Dims the window behind a dialog.
pub(crate) const SCRIM: Rgba = tint(0x00_0000, 50);

// Lines.
/// Separators and quiet outlines.
pub(crate) const LINE: Rgba = tint(WHITE, 8);
/// Outlines of inputs, buttons, and floating surfaces.
pub(crate) const OUTLINE: Rgba = tint(WHITE, 14);

// Fills laid over any surface.
pub(crate) const HOVER: Rgba = tint(WHITE, 5);
pub(crate) const SELECTED: Rgba = tint(WHITE, 9);
pub(crate) const SELECTED_HOVER: Rgba = tint(WHITE, 12);
/// Secondary buttons and switches that are off.
pub(crate) const CONTROL: Rgba = tint(WHITE, 8);
pub(crate) const CONTROL_HOVER: Rgba = tint(WHITE, 13);

// Text and icons, strongest first.
pub(crate) const TEXT: Rgba = solid(0xe6_e7ea);
/// Names in lists that are not selected.
pub(crate) const TEXT_SOFT: Rgba = solid(0xc9_ccd2);
/// Supporting labels and idle icons.
pub(crate) const TEXT_SECONDARY: Rgba = solid(0xa3_a7af);
/// Descriptions, placeholders, and metadata.
pub(crate) const TEXT_MUTED: Rgba = solid(0x86_8b95);
pub(crate) const TEXT_DISABLED: Rgba = solid(0x5c_6068);
/// Text on a filled button.
pub(crate) const ON_FILL: Rgba = solid(WHITE);

// Accent: links, focus rings, and the primary action.
pub(crate) const ACCENT: Rgba = solid(BLUE);
pub(crate) const ACCENT_SOFT: Rgba = tint(BLUE, 16);
pub(crate) const ACCENT_FILL: Rgba = solid(0x2b_68cb);
pub(crate) const ACCENT_FILL_HOVER: Rgba = solid(0x2f_6fd6);

// Status.
pub(crate) const SUCCESS: Rgba = solid(0x4c_c38a);
pub(crate) const WARNING: Rgba = solid(YELLOW);
pub(crate) const WARNING_SOFT: Rgba = tint(YELLOW, 14);
pub(crate) const WARNING_FILL: Rgba = solid(0x8a_622a);
/// An agent waiting for an answer.
pub(crate) const INPUT: Rgba = solid(0xc0_9be8);
pub(crate) const DANGER: Rgba = solid(RED);
pub(crate) const DANGER_SOFT: Rgba = tint(RED, 16);
pub(crate) const DANGER_FILL: Rgba = solid(0xb8_323d);
pub(crate) const DANGER_FILL_HOVER: Rgba = solid(0xc1_3b43);
/// The window close button's platform hover color.
pub(crate) const WINDOW_CLOSE: Rgba = solid(0xc4_2b1c);

// Session backends, matching the macOS sidebar.
pub(crate) const BACKEND_TMUX: Rgba = solid(0x54_c4bd);
pub(crate) const BACKEND_ZELLIJ: Rgba = solid(0xd9_b552);
pub(crate) const BACKEND_HERDR: Rgba = solid(0x85_a3f2);
pub(crate) const BACKEND_REX: Rgba = solid(0xc3_9ff0);
pub(crate) const BACKEND_T3: Rgba = solid(0x68_b5f6);

/// `color` covering `percent` of what is behind it.
pub(crate) const fn faded(color: Rgba, percent: u8) -> Rgba {
    Rgba {
        a: percent as f32 / 100.0,
        ..color
    }
}

/// The color `progress` (0 to 1) of the way from `from` to `to`.
pub(crate) fn mix(from: Rgba, to: Rgba, progress: f32) -> Rgba {
    let part = |from: f32, to: f32| from + (to - from) * progress;
    Rgba {
        r: part(from.r, to.r),
        g: part(from.g, to.g),
        b: part(from.b, to.b),
        a: part(from.a, to.a),
    }
}

/// A `0xRRGGBB` color that terminal content or a theme preview supplies.
#[allow(clippy::disallowed_methods)] // The one place content colors enter the UI.
pub(crate) fn content(value: u32) -> Rgba {
    gpui::rgb(value)
}

//! Every color the app draws outside the terminal grid.
//!
//! Views pick a color by its role, never by value, so a role looks the same
//! everywhere. Terminal content and theme previews keep their own palettes.
//!
//! Surface rule: any element floating independently over arbitrary content
//! (including light terminal themes such as Clear Light, Novel, or Ocean) must
//! use an opaque surface (`RAISED`, `HEADER_FOCUSED`, `WARNING_SURFACE`,
//! `DANGER_SURFACE`). Translucent tints (`HOVER`, `SELECTED`, `CONTROL`,
//! `*_SOFT`) belong only inside already opaque chrome containers.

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
/// Dialogs, menus, tooltips, drag previews, and the palette.
pub(crate) const RAISED: Rgba = solid(0x1c_1e23);
/// Opaque focused pane header above terminal content (safe over light themes).
pub(crate) const HEADER_FOCUSED: Rgba = solid(0x28_2b32);
/// Opaque warning banner and unsafe-paste prompt above terminal content.
pub(crate) const WARNING_SURFACE: Rgba = solid(0x2c_2416);
/// Opaque error/diagnostic banner above terminal content.
pub(crate) const DANGER_SURFACE: Rgba = solid(0x2e_191d);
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

// Typography, icon, spacing, and corner-radius scale shared across chrome.
pub(crate) const TEXT_BODY: f32 = 13.0;
pub(crate) const TEXT_BODY_LINE_HEIGHT: f32 = 18.0;
pub(crate) const TEXT_LABEL: f32 = 12.0;
pub(crate) const TEXT_LABEL_LINE_HEIGHT: f32 = 16.0;
pub(crate) const TEXT_CAPTION: f32 = 11.0;
pub(crate) const TEXT_CAPTION_LINE_HEIGHT: f32 = 15.0;

pub(crate) const ICON_SM: f32 = 14.0;
pub(crate) const ICON_MD: f32 = 16.0;

pub(crate) const SPACE_1: f32 = 4.0;
pub(crate) const SPACE_2: f32 = 8.0;
pub(crate) const SPACE_3: f32 = 12.0;
#[allow(dead_code)] // Shared spacing scale used by upcoming palette and Settings polish.
pub(crate) const SPACE_4: f32 = 16.0;

pub(crate) const RADIUS_SM: f32 = 6.0;
pub(crate) const RADIUS_MD: f32 = 8.0;
#[allow(dead_code)] // Shared popover/dialog radius used by upcoming palette and Settings polish.
pub(crate) const RADIUS_LG: f32 = 12.0;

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

#[cfg(test)]
mod tests {
    use super::*;

    fn composite(fg: Rgba, bg: Rgba) -> Rgba {
        let inv = 1.0 - fg.a;
        Rgba {
            r: fg.r * fg.a + bg.r * inv,
            g: fg.g * fg.a + bg.g * inv,
            b: fg.b * fg.a + bg.b * inv,
            a: 1.0,
        }
    }

    fn channel_luminance(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn contrast(fg: Rgba, bg: Rgba) -> f32 {
        let fg = composite(fg, bg);
        let l1 = 0.2126 * channel_luminance(fg.r)
            + 0.7152 * channel_luminance(fg.g)
            + 0.0722 * channel_luminance(fg.b);
        let l2 = 0.2126 * channel_luminance(bg.r)
            + 0.7152 * channel_luminance(bg.g)
            + 0.0722 * channel_luminance(bg.b);
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn floating_and_header_surfaces_are_opaque_with_readable_contrast() {
        for (name, surface) in [
            ("CHROME", CHROME),
            ("PANEL", PANEL),
            ("RAISED", RAISED),
            ("HEADER_FOCUSED", HEADER_FOCUSED),
            ("WARNING_SURFACE", WARNING_SURFACE),
            ("DANGER_SURFACE", DANGER_SURFACE),
            ("FIELD", FIELD),
        ] {
            assert!(
                (surface.a - 1.0).abs() < f32::EPSILON,
                "{name} must be opaque so light terminal themes cannot bleed through"
            );
        }

        // Minimum 4.5:1 WCAG AA contrast on standalone surfaces, filled buttons,
        // and selected rows.
        let selected_raised = composite(SELECTED, RAISED);
        let selected_chrome = composite(SELECTED, CHROME);
        for (pair, fg, bg) in [
            ("TEXT on HEADER_FOCUSED", TEXT, HEADER_FOCUSED),
            (
                "TEXT_SECONDARY on HEADER_FOCUSED",
                TEXT_SECONDARY,
                HEADER_FOCUSED,
            ),
            ("TEXT on WARNING_SURFACE", TEXT, WARNING_SURFACE),
            ("WARNING on WARNING_SURFACE", WARNING, WARNING_SURFACE),
            ("TEXT on DANGER_SURFACE", TEXT, DANGER_SURFACE),
            ("ON_FILL on ACCENT_FILL", ON_FILL, ACCENT_FILL),
            ("ON_FILL on WARNING_FILL", ON_FILL, WARNING_FILL),
            ("ON_FILL on DANGER_FILL", ON_FILL, DANGER_FILL),
            (
                "TEXT_SECONDARY on selected RAISED",
                TEXT_SECONDARY,
                selected_raised,
            ),
            (
                "TEXT_SECONDARY on selected CHROME",
                TEXT_SECONDARY,
                selected_chrome,
            ),
        ] {
            let ratio = contrast(fg, bg);
            assert!(
                ratio >= 4.5,
                "{pair} contrast ratio {ratio:.2}:1 must be at least 4.5:1"
            );
        }
    }
}

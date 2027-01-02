//! The app's icons: Lucide line icons compiled into the binary, so every
//! machine draws the same shapes no matter which fonts it has.

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, SharedString, Styled, Svg, px, svg};

macro_rules! icons {
    ($($(#[$meta:meta])* $name:ident => $file:literal,)+) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(crate) enum Icon {
            $($(#[$meta])* $name,)+
        }

        impl Icon {
            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$name,)+];

            const fn path(self) -> &'static str {
                match self {
                    $(Self::$name => concat!("icons/", $file, ".svg"),)+
                }
            }
        }

        fn bytes(path: &str) -> Option<&'static [u8]> {
            match path {
                $(concat!("icons/", $file, ".svg") => {
                    Some(include_bytes!(concat!("../icons/", $file, ".svg")))
                })+
                _ => None,
            }
        }
    };
}

icons! {
    ArrowDown => "arrow-down",
    ArrowUp => "arrow-up",
    Bot => "bot",
    Check => "check",
    ChevronDown => "chevron-down",
    ChevronLeft => "chevron-left",
    ChevronRight => "chevron-right",
    ChevronUp => "chevron-up",
    ChevronsUpDown => "chevrons-up-down",
    Copy => "copy",
    CornerDownLeft => "corner-down-left",
    Ellipsis => "ellipsis",
    Folder => "folder",
    GitBranch => "git-branch",
    GitPullRequest => "git-pull-request",
    Info => "info",
    Keyboard => "keyboard",
    #[cfg_attr(not(windows), allow(dead_code))]
    Layers => "layers",
    ListFilter => "list-filter",
    Loader => "loader",
    Maximize2 => "maximize-2",
    MessagesSquare => "messages-square",
    Minus => "minus",
    Palette => "palette",
    PanelLeft => "panel-left",
    Plus => "plus",
    RefreshCw => "refresh-cw",
    Search => "search",
    Server => "server",
    Settings => "settings",
    Square => "square",
    SquareSplitHorizontal => "square-split-horizontal",
    SquareSplitVertical => "square-split-vertical",
    Terminal => "terminal",
    X => "x",
}

/// Serves the icons to GPUI's SVG renderer.
pub(crate) struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(bytes(path).map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// An icon `size` pixels square. Icons do not inherit the text color around
/// them, so the caller names one.
pub(crate) fn icon(icon: Icon, size: f32, color: impl Into<Hsla>) -> Svg {
    svg()
        .path(icon.path())
        .size(px(size))
        .flex_none()
        .text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads_and_unknown_paths_do_not() {
        for icon in Icon::ALL {
            let svg = Assets.load(icon.path()).expect("load").expect("icon");
            assert!(std::str::from_utf8(&svg).expect("utf8").contains("<svg"));
        }
        assert!(Assets.load("icons/missing.svg").expect("load").is_none());
    }
}

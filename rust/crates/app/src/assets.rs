//! Embedded icon set: 16-unit, 1.5px outline glyphs (Latch iconography).
//! GPUI tints an SVG with the element's text color, so strokes are black here.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Grip,
    GripVertical,
    Send,
    Stop,
    Thinking,
    Globe,
    ChevronDown,
    ChevronUp,
    ChevronLeft,
    ChevronRight,
    Chat,
    Book,
    Memory,
    Skills,
    Clock,
    Moon,
    Sun,
    Settings,
    Plus,
    More,
    Check,
    Close,
    Minus,
    Warning,
    Error,
    Info,
    Dock,
    Branch,
    Copy,
    Trash,
    Folder,
    Search,
    ArrowUp,
    ArrowDown,
    External,
    Refresh,
    Model,
}

impl Icon {
    pub fn path(self) -> SharedString {
        SharedString::new_static(match self {
            Icon::Grip => "icons/grip.svg",
            Icon::GripVertical => "icons/grip-vertical.svg",
            Icon::Send => "icons/send.svg",
            Icon::Stop => "icons/stop.svg",
            Icon::Thinking => "icons/thinking.svg",
            Icon::Globe => "icons/globe.svg",
            Icon::ChevronDown => "icons/chevron-down.svg",
            Icon::ChevronUp => "icons/chevron-up.svg",
            Icon::ChevronLeft => "icons/chevron-left.svg",
            Icon::ChevronRight => "icons/chevron-right.svg",
            Icon::Chat => "icons/chat.svg",
            Icon::Book => "icons/book.svg",
            Icon::Memory => "icons/memory.svg",
            Icon::Skills => "icons/skills.svg",
            Icon::Clock => "icons/clock.svg",
            Icon::Moon => "icons/moon.svg",
            Icon::Sun => "icons/sun.svg",
            Icon::Settings => "icons/settings.svg",
            Icon::Plus => "icons/plus.svg",
            Icon::More => "icons/more.svg",
            Icon::Check => "icons/check.svg",
            Icon::Close => "icons/close.svg",
            Icon::Minus => "icons/minus.svg",
            Icon::Warning => "icons/warning.svg",
            Icon::Error => "icons/error.svg",
            Icon::Info => "icons/info.svg",
            Icon::Dock => "icons/dock.svg",
            Icon::Branch => "icons/branch.svg",
            Icon::Copy => "icons/copy.svg",
            Icon::Trash => "icons/trash.svg",
            Icon::Folder => "icons/folder.svg",
            Icon::Search => "icons/search.svg",
            Icon::ArrowUp => "icons/arrow-up.svg",
            Icon::ArrowDown => "icons/arrow-down.svg",
            Icon::External => "icons/external.svg",
            Icon::Refresh => "icons/refresh.svg",
            Icon::Model => "icons/model.svg",
        })
    }
}

fn glyph(body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#
    )
}

fn source(path: &str) -> Option<String> {
    let body = match path {
        "icons/grip.svg" => {
            r#"<g fill="black" stroke="none"><circle cx="6" cy="4" r="1"/><circle cx="10" cy="4" r="1"/><circle cx="6" cy="8" r="1"/><circle cx="10" cy="8" r="1"/><circle cx="6" cy="12" r="1"/><circle cx="10" cy="12" r="1"/></g>"#
        }
        "icons/grip-vertical.svg" => {
            r#"<g fill="black" stroke="none"><circle cx="4" cy="6" r="1"/><circle cx="8" cy="6" r="1"/><circle cx="12" cy="6" r="1"/><circle cx="4" cy="10" r="1"/><circle cx="8" cy="10" r="1"/><circle cx="12" cy="10" r="1"/></g>"#
        }
        "icons/send.svg" | "icons/arrow-up.svg" => r#"<path d="M8 13V3M3.5 7.5 8 3l4.5 4.5"/>"#,
        "icons/arrow-down.svg" => r#"<path d="M8 3v10M3.5 8.5 8 13l4.5-4.5"/>"#,
        "icons/stop.svg" => r#"<rect x="4" y="4" width="8" height="8" rx="1.5" fill="black"/>"#,
        "icons/thinking.svg" => {
            r#"<path d="M8 2.5a4 4 0 0 0-2.5 7.1V11h5V9.6A4 4 0 0 0 8 2.5Z"/><path d="M6.5 13.5h3"/>"#
        }
        "icons/globe.svg" => {
            r#"<circle cx="8" cy="8" r="5.5"/><path d="M2.5 8h11M8 2.5c1.6 1.6 2.3 3.4 2.3 5.5S9.6 11.9 8 13.5M8 2.5C6.4 4.1 5.7 5.9 5.7 8s.7 3.9 2.3 5.5"/>"#
        }
        "icons/chevron-down.svg" => r#"<path d="m4 6 4 4 4-4"/>"#,
        "icons/chevron-up.svg" => r#"<path d="m4 10 4-4 4 4"/>"#,
        "icons/chevron-left.svg" => r#"<path d="m10 4-4 4 4 4"/>"#,
        "icons/chevron-right.svg" => r#"<path d="m6 4 4 4-4 4"/>"#,
        "icons/chat.svg" => {
            r#"<path d="M3 4.5A1.5 1.5 0 0 1 4.5 3h7A1.5 1.5 0 0 1 13 4.5v5A1.5 1.5 0 0 1 11.5 11H7l-3 2.5V11h.5"/>"#
        }
        "icons/book.svg" => {
            r#"<path d="M3 3.5h4a1 1 0 0 1 1 1v8.5a1.5 1.5 0 0 0-1.5-1.5H3V3.5ZM13 3.5H9a1 1 0 0 0-1 1v8.5a1.5 1.5 0 0 1 1.5-1.5H13V3.5Z"/>"#
        }
        "icons/memory.svg" => r#"<path d="M5 3h6l2 3-5 7-5-7 2-3Z"/><path d="M3 6h10"/>"#,
        "icons/skills.svg" => {
            r#"<rect x="2.5" y="2.5" width="4.5" height="4.5" rx="1"/><rect x="9" y="2.5" width="4.5" height="4.5" rx="1"/><rect x="2.5" y="9" width="4.5" height="4.5" rx="1"/><rect x="9" y="9" width="4.5" height="4.5" rx="1"/>"#
        }
        "icons/clock.svg" => r#"<circle cx="8" cy="8.5" r="5"/><path d="M8 6v2.5l1.8 1.2M6 2h4"/>"#,
        "icons/moon.svg" => r#"<path d="M12.5 9.5A5 5 0 0 1 6.5 3.5a5 5 0 1 0 6 6Z"/>"#,
        "icons/sun.svg" => {
            r#"<circle cx="8" cy="8" r="2.5"/><path d="M8 1.5V3M8 13v1.5M1.5 8H3M13 8h1.5M3.4 3.4l1 1M11.6 11.6l1 1M3.4 12.6l1-1M11.6 4.4l1-1"/>"#
        }
        "icons/settings.svg" => {
            r#"<path stroke-linejoin="round" d="M6.93 1.79 9.07 1.79 9.39 3.51 10.19 3.84 11.64 2.86 13.14 4.36 12.16 5.81 12.49 6.61 14.21 6.93 14.21 9.07 12.49 9.39 12.16 10.19 13.14 11.64 11.64 13.14 10.19 12.16 9.39 12.49 9.07 14.21 6.93 14.21 6.61 12.49 5.81 12.16 4.36 13.14 2.86 11.64 3.84 10.19 3.51 9.39 1.79 9.07 1.79 6.93 3.51 6.61 3.84 5.81 2.86 4.36 4.36 2.86 5.81 3.84 6.61 3.51Z"/><circle cx="8" cy="8" r="2"/>"#
        }
        "icons/plus.svg" => r#"<path d="M8 3v10M3 8h10"/>"#,
        "icons/more.svg" => {
            r#"<g fill="black" stroke="none"><circle cx="4" cy="8" r="1.1"/><circle cx="8" cy="8" r="1.1"/><circle cx="12" cy="8" r="1.1"/></g>"#
        }
        "icons/check.svg" => r#"<path d="m3.5 8.5 3 3 6-7"/>"#,
        "icons/close.svg" => r#"<path d="m4 4 8 8M12 4l-8 8"/>"#,
        "icons/minus.svg" => r#"<path d="M3.5 8h9"/>"#,
        "icons/warning.svg" => r#"<path d="M8 2.5 14 13H2L8 2.5Z"/><path d="M8 7v2.5M8 11.2v.1"/>"#,
        "icons/error.svg" => r#"<circle cx="8" cy="8" r="5.5"/><path d="M8 5v3.5M8 10.8v.1"/>"#,
        "icons/info.svg" => r#"<circle cx="8" cy="8" r="5.5"/><path d="M8 7.5V11M8 5.2v.1"/>"#,
        "icons/dock.svg" => {
            r#"<rect x="2.5" y="3" width="11" height="10" rx="1.5"/><path d="M10 3v10"/>"#
        }
        "icons/branch.svg" => {
            r#"<circle cx="5" cy="4" r="1.5"/><circle cx="5" cy="12" r="1.5"/><circle cx="11" cy="6" r="1.5"/><path d="M5 5.5v5M11 7.5c0 2-6 1.5-6 3"/>"#
        }
        "icons/copy.svg" => {
            r#"<rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V4A1.5 1.5 0 0 0 9 2.5H4A1.5 1.5 0 0 0 2.5 4v5A1.5 1.5 0 0 0 4 10.5h1.5"/>"#
        }
        "icons/trash.svg" => r#"<path d="M3 4.5h10M6.5 4.5V3h3v1.5M4.5 4.5l.7 8.5h5.6l.7-8.5"/>"#,
        "icons/folder.svg" => {
            r#"<path d="M2.5 4.5A1 1 0 0 1 3.5 3.5h3l1.5 1.5h4.5a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1v-7.5Z"/>"#
        }
        "icons/search.svg" => r#"<circle cx="7" cy="7" r="4"/><path d="m10 10 3.5 3.5"/>"#,
        "icons/external.svg" => {
            r#"<path d="M9 3h4v4M13 3 7.5 8.5M11 9.5V12a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h2.5"/>"#
        }
        "icons/refresh.svg" => r#"<path d="M13 8a5 5 0 1 1-1.5-3.5M13 3v2.5h-2.5"/>"#,
        "icons/model.svg" => {
            r#"<rect x="4.5" y="4.5" width="7" height="7" rx="1.5"/><path d="M6.5 2v2.5M9.5 2v2.5M6.5 11.5V14M9.5 11.5V14M2 6.5h2.5M2 9.5h2.5M11.5 6.5H14M11.5 9.5H14"/>"#
        }
        _ => return None,
    };
    Some(glyph(body))
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(source(path).map(|svg| Cow::Owned(svg.into_bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(if path.is_empty() || path == "icons" || path == "icons/" {
            ICONS.iter().map(|icon| icon.path()).collect()
        } else {
            Vec::new()
        })
    }
}

const ICONS: &[Icon] = &[
    Icon::Grip,
    Icon::GripVertical,
    Icon::Send,
    Icon::Stop,
    Icon::Thinking,
    Icon::Globe,
    Icon::ChevronDown,
    Icon::ChevronUp,
    Icon::ChevronLeft,
    Icon::ChevronRight,
    Icon::Chat,
    Icon::Book,
    Icon::Memory,
    Icon::Skills,
    Icon::Clock,
    Icon::Moon,
    Icon::Sun,
    Icon::Settings,
    Icon::Plus,
    Icon::More,
    Icon::Check,
    Icon::Close,
    Icon::Minus,
    Icon::Warning,
    Icon::Error,
    Icon::Info,
    Icon::Dock,
    Icon::Branch,
    Icon::Copy,
    Icon::Trash,
    Icon::Folder,
    Icon::Search,
    Icon::ArrowUp,
    Icon::ArrowDown,
    Icon::External,
    Icon::Refresh,
    Icon::Model,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_has_an_svg() {
        for icon in ICONS {
            assert!(source(&icon.path()).is_some(), "{icon:?}");
        }
    }
}

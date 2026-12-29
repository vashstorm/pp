//! Theme palettes and the active appearance state (theme, icon mode, tool style).
use std::cell::Cell;

use pp_config::config::{IconMode, Theme, ToolStyle};

pub use palette::{Palette, palette_for};

mod palette;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Appearance {
    pub theme: Theme,
    pub icons: IconMode,
    pub tools: ToolStyle,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::Default,
            icons: IconMode::Nerd,
            tools: ToolStyle::Classic,
        }
    }
}

thread_local! {
    static ACTIVE: Cell<Appearance> = const { Cell::new(Appearance {
        theme: Theme::Default,
        icons: IconMode::Nerd,
        tools: ToolStyle::Classic,
    }) };
}

pub fn current_appearance() -> Appearance {
    ACTIVE.with(Cell::get)
}

pub fn current() -> (Theme, IconMode) {
    let a = ACTIVE.with(Cell::get);
    (a.theme, a.icons)
}

pub fn current_theme() -> Theme {
    current_appearance().theme
}

pub fn current_icons() -> IconMode {
    current_appearance().icons
}

pub fn current_tool_style() -> ToolStyle {
    current_appearance().tools
}

pub fn is_ascii() -> bool {
    current_icons() == IconMode::Ascii
}

pub fn set_active(theme: Theme, icons: IconMode) {
    ACTIVE.with(|cell| {
        let mut a = cell.get();
        a.theme = theme;
        a.icons = icons;
        cell.set(a);
    });
}

pub fn set_active_appearance(theme: Theme, icons: IconMode, tools: ToolStyle) {
    ACTIVE.with(|cell| {
        cell.set(Appearance {
            theme,
            icons,
            tools,
        })
    });
}

pub fn palette() -> &'static Palette {
    palette_for(current_theme())
}

macro_rules! palette_getters {
    ($($vis:vis $name:ident => $field:ident),* $(,)?) => {
        $($vis fn $name() -> ratatui::style::Color {
            crate::theme::palette().$field
        })*
    };
}
pub(crate) use palette_getters;

macro_rules! icon_triples {
    ($($vis:vis $name:ident => ($nerd:literal, $unicode:literal, $ascii:literal)),* $(,)?) => {
        $($vis fn $name(icons: pp_config::config::IconMode) -> &'static str {
            match icons {
                pp_config::config::IconMode::Nerd => $nerd,
                pp_config::config::IconMode::Unicode => $unicode,
                pp_config::config::IconMode::Ascii => $ascii,
            }
        })*
    };
}
pub(crate) use icon_triples;

pub fn is_light_color(color: ratatui::style::Color) -> bool {
    matches!(
        color,
        ratatui::style::Color::Rgb(r, g, b)
            if 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) >= 128_000
    )
}

pub fn selection_icon(multi: bool, selected: bool) -> &'static str {
    match current_icons() {
        IconMode::Nerd => match (multi, selected) {
            // Use large outlined glyphs from the same family so the icon does not shrink through
            // font fallback once selected.
            (true, true) => "󰄲",
            (true, false) => "󰄱",
            (false, true) => "󰐾",
            (false, false) => "󰐽",
        },
        IconMode::Unicode => match (multi, selected) {
            (true, true) => "▣",
            (true, false) => "□",
            (false, true) => "◉",
            (false, false) => "○",
        },
        IconMode::Ascii => match (multi, selected) {
            (true, true) => "[x]",
            (true, false) => "[ ]",
            (false, true) => "(o)",
            (false, false) => "( )",
        },
    }
}

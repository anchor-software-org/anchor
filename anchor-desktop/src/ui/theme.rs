//! Taskias-matched Nord slate surface lightness (`#2e3440` / `#3b4252` / `#434c5e`)
//! paired with Anchor's sky-blue accent (`#5b9bea`).

use gpui::{Rgba, rgb};

/// Primary background (matches Taskias `--dark0`).
pub fn ink() -> Rgba {
    rgb(0x2e3440)
}

/// Elevated / hover surface (matches Taskias `--dark1`).
pub fn surface() -> Rgba {
    rgb(0x3b4252)
}

/// Subtle row hover / quiet button hover (matches Taskias `--dark1`).
pub fn water_deep() -> Rgba {
    rgb(0x3b4252)
}

/// Active selection surface (matches Taskias `--dark2`).
pub fn water_mid() -> Rgba {
    rgb(0x434c5e)
}

/// Crisp 1px hairlines (matches Taskias `--dark2`).
pub fn border() -> Rgba {
    rgb(0x434c5e)
}

/// Anchor sky accent (lifted slightly for contrast on `#2e3440`).
pub fn sky() -> Rgba {
    rgb(0x5b9bea)
}

pub fn sky_hover() -> Rgba {
    rgb(0x73aef0)
}

/// Connected status green (matches Taskias Nord `--green`).
pub fn green() -> Rgba {
    rgb(0xa3be8c)
}

/// Primary text (matches Taskias `--light2`).
pub fn splash() -> Rgba {
    rgb(0xeceff4)
}

/// Secondary interactive text (matches Taskias `--light1`).
pub fn splash_ring() -> Rgba {
    rgb(0xe5e9f0)
}

/// Muted metadata text (matches Taskias `--light0`).
pub fn rock_highlight() -> Rgba {
    rgb(0xd8dee9)
}

/// Faint labels / secondary hints.
pub fn rock() -> Rgba {
    rgb(0x9aa5b8)
}

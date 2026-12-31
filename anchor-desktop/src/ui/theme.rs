//! Theme schema, strict validation, built-in presets, persistent storage,
//! and lock-free/RwLock active palette getters for Anchor v2 GPUI.

use std::{
    collections::HashMap,
    fmt, fs,
    path::{Path, PathBuf},
    sync::{OnceLock, RwLock},
};

use gpui::{Rgba, rgb};
use serde::{Deserialize, Serialize};

use std::sync::atomic::{AtomicU32, Ordering};

static UI_SCALE_PCT: AtomicU32 = AtomicU32::new(100);

pub fn ui_scale() -> f32 {
    UI_SCALE_PCT.load(Ordering::Relaxed) as f32 / 100.0
}

pub fn adjust_ui_scale(delta_pct: i32) -> u32 {
    let cur = UI_SCALE_PCT.load(Ordering::Relaxed) as i32;
    let next = (cur + delta_pct).clamp(75, 200) as u32;
    UI_SCALE_PCT.store(next, Ordering::Relaxed);
    next
}

pub fn reset_ui_scale() -> u32 {
    UI_SCALE_PCT.store(100, Ordering::Relaxed);
    100
}

/// Scaled pixel helper used by UI views so `Ctrl+` / `Ctrl-` / `Ctrl+0` scales
/// typography, spacing, icons, and layout uniformly.
#[inline]
pub fn spx(v: f32) -> gpui::Pixels {
    gpui::px(v * ui_scale())
}

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_THEME_JSON_BYTES: usize = 32 * 1024;
pub const DEFAULT_THEME_ID: &str = "anchor-nord";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeColors {
    pub bg: String,
    pub surface: String,
    pub border: String,
    pub accent: String,
    pub accent_hover: String,
    pub connected: String,
    pub danger: String,
    pub warning: String,
    pub text_primary: String,
    pub text_secondary: String,
    pub text_muted: String,
    #[serde(default)]
    pub icon: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeConfig {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub colors: ThemeColors,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThemeError {
    Oversized { max_bytes: usize, actual_bytes: usize },
    InvalidJson(String),
    UnsupportedSchemaVersion(u32),
    InvalidId(String),
    InvalidName(String),
    InvalidColor { field: &'static str, value: String },
    NotFound(String),
    CannotDeleteBuiltin(String),
    IdTaken(String),
    Io(String),
}

impl fmt::Display for ThemeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ThemeError::Oversized {
                max_bytes,
                actual_bytes,
            } => write!(
                f,
                "theme JSON too large ({actual_bytes} bytes; max {max_bytes} bytes)"
            ),
            ThemeError::InvalidJson(msg) => write!(f, "invalid theme JSON: {msg}"),
            ThemeError::UnsupportedSchemaVersion(v) => {
                write!(f, "unsupported theme schema_version {v} (expected {SCHEMA_VERSION})")
            }
            ThemeError::InvalidId(id) => write!(
                f,
                "invalid theme id '{id}': must be 1–64 chars matching ^[a-z0-9][a-z0-9_-]{{0,63}}$"
            ),
            ThemeError::InvalidName(msg) => write!(f, "invalid theme name: {msg}"),
            ThemeError::InvalidColor { field, value } => {
                write!(f, "invalid hex color for '{field}': '{value}' (expected #RRGGBB)")
            }
            ThemeError::NotFound(id) => write!(f, "theme '{id}' not found"),
            ThemeError::CannotDeleteBuiltin(id) => {
                write!(f, "cannot delete built-in theme '{id}'")
            }
            ThemeError::IdTaken(id) => {
                write!(f, "another theme already has the ID '{id}', choose a different one")
            }
            ThemeError::Io(msg) => write!(f, "theme storage error: {msg}"),
        }
    }
}

impl std::error::Error for ThemeError {}

/// Strictly validate `^[a-z0-9][a-z0-9_-]{0,63}$` to prevent path traversal
/// and guarantee deterministic upsert-by-ID semantics.
pub fn validate_id(id: &str) -> Result<String, ThemeError> {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return Err(ThemeError::InvalidId(id.to_string()));
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(ThemeError::InvalidId(id.to_string()));
    }
    for &b in &bytes[1..] {
        if !(b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
            return Err(ThemeError::InvalidId(id.to_string()));
        }
    }
    Ok(id.to_string())
}

/// Strip control characters, trim whitespace, and enforce 1..=64 chars.
pub fn sanitize_name(name: &str) -> Result<String, ThemeError> {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err(ThemeError::InvalidName("name must not be empty".into()));
    }
    if trimmed.chars().count() > 64 {
        return Err(ThemeError::InvalidName("name must be at most 64 characters".into()));
    }
    Ok(trimmed.to_string())
}

/// Validate `^#[0-9A-Fa-f]{6}$` and normalize to uppercase `#RRGGBB`.
pub fn validate_hex(field: &'static str, value: &str) -> Result<String, ThemeError> {
    let bytes = value.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return Err(ThemeError::InvalidColor {
            field,
            value: value.to_string(),
        });
    }
    Ok(value.to_ascii_uppercase())
}

/// Parse a validated `#RRGGBB` hex string into a 24-bit RGB integer.
pub fn parse_hex_u32(hex: &str) -> Option<u32> {
    let bytes = hex.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return None;
    }
    u32::from_str_radix(&hex[1..], 16).ok()
}

impl ThemeConfig {
    pub fn validate_and_normalize(self) -> Result<Self, ThemeError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(ThemeError::UnsupportedSchemaVersion(self.schema_version));
        }
        let id = validate_id(&self.id)?;
        let name = sanitize_name(&self.name)?;
        let colors = ThemeColors {
            bg: validate_hex("bg", &self.colors.bg)?,
            surface: validate_hex("surface", &self.colors.surface)?,
            border: validate_hex("border", &self.colors.border)?,
            accent: validate_hex("accent", &self.colors.accent)?,
            accent_hover: validate_hex("accent_hover", &self.colors.accent_hover)?,
            connected: validate_hex("connected", &self.colors.connected)?,
            danger: validate_hex("danger", &self.colors.danger)?,
            warning: validate_hex("warning", &self.colors.warning)?,
            text_primary: validate_hex("text_primary", &self.colors.text_primary)?,
            text_secondary: validate_hex("text_secondary", &self.colors.text_secondary)?,
            text_muted: validate_hex("text_muted", &self.colors.text_muted)?,
            icon: if self.colors.icon.trim().is_empty() {
                validate_hex("accent", &self.colors.accent)?
            } else {
                validate_hex("icon", &self.colors.icon)?
            },
        };
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            id,
            name,
            colors,
        })
    }

    pub fn from_json_str(raw: &str) -> Result<Self, ThemeError> {
        if raw.len() > MAX_THEME_JSON_BYTES {
            return Err(ThemeError::Oversized {
                max_bytes: MAX_THEME_JSON_BYTES,
                actual_bytes: raw.len(),
            });
        }
        let parsed: ThemeConfig =
            serde_json::from_str(raw).map_err(|e| ThemeError::InvalidJson(e.to_string()))?;
        parsed.validate_and_normalize()
    }

    pub fn to_json_pretty(&self) -> Result<String, ThemeError> {
        let normalized = self.clone().validate_and_normalize()?;
        serde_json::to_string_pretty(&normalized).map_err(|e| ThemeError::InvalidJson(e.to_string()))
    }

    pub fn to_json_compact(&self) -> Result<String, ThemeError> {
        let normalized = self.clone().validate_and_normalize()?;
        serde_json::to_string(&normalized).map_err(|e| ThemeError::InvalidJson(e.to_string()))
    }
}

/// 5 dark, high-contrast built-in themes.
pub fn builtin_themes() -> Vec<ThemeConfig> {
    vec![
        ThemeConfig {
            schema_version: SCHEMA_VERSION,
            id: "anchor-nord".into(),
            name: "Anchor Nord".into(),
            colors: ThemeColors {
                bg: "#2E3440".into(),
                surface: "#3B4252".into(),
                border: "#434C5E".into(),
                accent: "#5B9BEA".into(),
                accent_hover: "#73AEF0".into(),
                connected: "#A3BE8C".into(),
                danger: "#BF616A".into(),
                warning: "#EBCB8B".into(),
                text_primary: "#ECEFF4".into(),
                text_secondary: "#E5E9F0".into(),
                text_muted: "#D8DEE9".into(),
                icon: "#5B9BEA".into(),
            },
        },
        ThemeConfig {
            schema_version: SCHEMA_VERSION,
            id: "catppuccin-mocha".into(),
            name: "Catppuccin Mocha".into(),
            colors: ThemeColors {
                bg: "#1E1E2E".into(),
                surface: "#313244".into(),
                border: "#45475A".into(),
                accent: "#89B4FA".into(),
                accent_hover: "#B4BEFE".into(),
                connected: "#A6E3A1".into(),
                danger: "#F38BA8".into(),
                warning: "#F9E2AF".into(),
                text_primary: "#CDD6F4".into(),
                text_secondary: "#BAC2DE".into(),
                text_muted: "#A6ADC8".into(),
                icon: "#89B4FA".into(),
            },
        },
        ThemeConfig {
            schema_version: SCHEMA_VERSION,
            id: "tokyo-night".into(),
            name: "Tokyo Night".into(),
            colors: ThemeColors {
                bg: "#1A1B26".into(),
                surface: "#24283B".into(),
                border: "#414868".into(),
                accent: "#7AA2F7".into(),
                accent_hover: "#89B4FA".into(),
                connected: "#9ECE6A".into(),
                danger: "#F7768E".into(),
                warning: "#E0AF68".into(),
                text_primary: "#C0CAF5".into(),
                text_secondary: "#A9B1D6".into(),
                text_muted: "#9AA5CE".into(),
                icon: "#7AA2F7".into(),
            },
        },
        ThemeConfig {
            schema_version: SCHEMA_VERSION,
            id: "gruvbox-dark".into(),
            name: "Gruvbox Dark".into(),
            colors: ThemeColors {
                bg: "#282828".into(),
                surface: "#3C3836".into(),
                border: "#504945".into(),
                accent: "#83A598".into(),
                accent_hover: "#8EC07C".into(),
                connected: "#B8BB26".into(),
                danger: "#FB4934".into(),
                warning: "#FABD2F".into(),
                text_primary: "#EBDBB2".into(),
                text_secondary: "#D5C4A1".into(),
                text_muted: "#BDAE93".into(),
                icon: "#83A598".into(),
            },
        },
        ThemeConfig {
            schema_version: SCHEMA_VERSION,
            id: "everforest-dark".into(),
            name: "Everforest Dark".into(),
            colors: ThemeColors {
                bg: "#2D353B".into(),
                surface: "#343F44".into(),
                border: "#475258".into(),
                accent: "#7FBBB3".into(),
                accent_hover: "#83C092".into(),
                connected: "#A7C080".into(),
                danger: "#E67E80".into(),
                warning: "#DBBC7F".into(),
                text_primary: "#D3C6AA".into(),
                text_secondary: "#C5B9A0".into(),
                text_muted: "#9DA9A0".into(),
                icon: "#7FBBB3".into(),
            },
        },
    ]
}

pub fn is_builtin_id(id: &str) -> bool {
    matches!(
        id,
        "anchor-nord" | "catppuccin-mocha" | "tokyo-night" | "gruvbox-dark" | "everforest-dark"
    )
}

#[derive(Clone, Copy, Debug)]
struct ActivePalette {
    bg: u32,
    surface: u32,
    border: u32,
    accent: u32,
    accent_hover: u32,
    connected: u32,
    danger: u32,
    warning: u32,
    text_primary: u32,
    text_secondary: u32,
    text_muted: u32,
    text_faint: u32,
    icon: u32,
}

impl Default for ActivePalette {
    fn default() -> Self {
        Self::from_config(&builtin_themes()[0])
    }
}

impl ActivePalette {
    fn from_config(cfg: &ThemeConfig) -> Self {
        let bg = parse_hex_u32(&cfg.colors.bg).unwrap_or(0x2E3440);
        let accent = parse_hex_u32(&cfg.colors.accent).unwrap_or(0x5B9BEA);
        let text_muted = parse_hex_u32(&cfg.colors.text_muted).unwrap_or(0xD8DEE9);
        let text_faint = if cfg.id == DEFAULT_THEME_ID && bg == 0x2E3440 && text_muted == 0xD8DEE9 {
            0x9AA5B8
        } else {
            blend_rgb(text_muted, bg, 0.62)
        };
        let icon = parse_hex_u32(&cfg.colors.icon).unwrap_or(accent);
        Self {
            bg,
            surface: parse_hex_u32(&cfg.colors.surface).unwrap_or(0x3B4252),
            border: parse_hex_u32(&cfg.colors.border).unwrap_or(0x434C5E),
            accent,
            accent_hover: parse_hex_u32(&cfg.colors.accent_hover).unwrap_or(0x73AEF0),
            connected: parse_hex_u32(&cfg.colors.connected).unwrap_or(0xA3BE8C),
            danger: parse_hex_u32(&cfg.colors.danger).unwrap_or(0xBF616A),
            warning: parse_hex_u32(&cfg.colors.warning).unwrap_or(0xEBCB8B),
            text_primary: parse_hex_u32(&cfg.colors.text_primary).unwrap_or(0xECEFF4),
            text_secondary: parse_hex_u32(&cfg.colors.text_secondary).unwrap_or(0xE5E9F0),
            text_muted,
            text_faint,
            icon,
        }
    }
}

fn blend_rgb(fg: u32, bg: u32, fg_weight: f32) -> u32 {
    let bg_weight = 1.0 - fg_weight;
    let r = ((((fg >> 16) & 0xFF) as f32) * fg_weight + (((bg >> 16) & 0xFF) as f32) * bg_weight)
        .round()
        .clamp(0.0, 255.0) as u32;
    let g = ((((fg >> 8) & 0xFF) as f32) * fg_weight + (((bg >> 8) & 0xFF) as f32) * bg_weight)
        .round()
        .clamp(0.0, 255.0) as u32;
    let b = (((fg & 0xFF) as f32) * fg_weight + ((bg & 0xFF) as f32) * bg_weight)
        .round()
        .clamp(0.0, 255.0) as u32;
    (r << 16) | (g << 8) | b
}

static ACTIVE_PALETTE: OnceLock<RwLock<ActivePalette>> = OnceLock::new();
static GLOBAL_STORE: OnceLock<RwLock<ThemeStore>> = OnceLock::new();

fn active_palette_lock() -> &'static RwLock<ActivePalette> {
    ACTIVE_PALETTE.get_or_init(|| RwLock::new(ActivePalette::default()))
}

fn set_active_palette(cfg: &ThemeConfig) {
    if let Ok(mut guard) = active_palette_lock().write() {
        *guard = ActivePalette::from_config(cfg);
    }
}

#[inline]
fn palette() -> ActivePalette {
    active_palette_lock()
        .read()
        .map(|g| *g)
        .unwrap_or_default()
}

/// Primary background.
pub fn ink() -> Rgba {
    rgb(palette().bg)
}

/// Elevated / hover surface.
pub fn surface() -> Rgba {
    rgb(palette().surface)
}

/// Subtle row hover / quiet button hover.
pub fn water_deep() -> Rgba {
    rgb(palette().surface)
}

/// Active selection surface.
pub fn water_mid() -> Rgba {
    rgb(palette().border)
}

/// Crisp 1px hairlines.
pub fn border() -> Rgba {
    rgb(palette().border)
}

/// Primary accent.
pub fn sky() -> Rgba {
    rgb(palette().accent)
}

/// Accent hover.
pub fn sky_hover() -> Rgba {
    rgb(palette().accent_hover)
}

/// Connected status green.
pub fn green() -> Rgba {
    rgb(palette().connected)
}

/// Danger / destructive red.
pub fn danger() -> Rgba {
    rgb(palette().danger)
}

/// Warning / amber.
pub fn warning() -> Rgba {
    rgb(palette().warning)
}

/// Primary text.
pub fn splash() -> Rgba {
    rgb(palette().text_primary)
}

/// Secondary interactive text.
pub fn splash_ring() -> Rgba {
    rgb(palette().text_secondary)
}

/// Muted metadata text.
pub fn rock_highlight() -> Rgba {
    rgb(palette().text_muted)
}

/// Faint labels / secondary hints.
pub fn rock() -> Rgba {
    rgb(palette().text_faint)
}

/// App logo / brand icon tint.
pub fn app_icon() -> Rgba {
    rgb(palette().icon)
}

/// Persistent theme store backed by `<config_dir>/themes/<id>.json` and
/// `<config_dir>/active_theme.txt`.
pub struct ThemeStore {
    config_dir: PathBuf,
    themes: HashMap<String, ThemeConfig>,
    active_id: String,
}

impl ThemeStore {
    pub fn load_from_dir(config_dir: PathBuf) -> Self {
        let mut themes = HashMap::new();
        for preset in builtin_themes() {
            themes.insert(preset.id.clone(), preset);
        }

        let themes_dir = config_dir.join("themes");
        if let Ok(entries) = fs::read_dir(&themes_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(meta) = fs::metadata(&path)
                    && meta.len() as usize > MAX_THEME_JSON_BYTES
                {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(&path)
                    && let Ok(cfg) = ThemeConfig::from_json_str(&raw)
                {
                    themes.insert(cfg.id.clone(), cfg);
                }
            }
        }

        let active_path = config_dir.join("active_theme.txt");
        let saved_active = fs::read_to_string(&active_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|id| themes.contains_key(id))
            .unwrap_or_else(|| DEFAULT_THEME_ID.to_string());

        Self {
            config_dir,
            themes,
            active_id: saved_active,
        }
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.config_dir.join("themes")
    }

    pub fn active_id(&self) -> &str {
        &self.active_id
    }

    pub fn active_theme(&self) -> ThemeConfig {
        self.themes
            .get(&self.active_id)
            .cloned()
            .unwrap_or_else(|| builtin_themes().remove(0))
    }

    pub fn get(&self, id: &str) -> Option<ThemeConfig> {
        self.themes.get(id).cloned()
    }

    pub fn list(&self) -> Vec<ThemeConfig> {
        let builtin_order = [
            "anchor-nord",
            "catppuccin-mocha",
            "tokyo-night",
            "gruvbox-dark",
            "everforest-dark",
        ];
        let mut out = Vec::with_capacity(self.themes.len());
        for bid in builtin_order {
            if let Some(t) = self.themes.get(bid) {
                out.push(t.clone());
            }
        }
        let mut custom: Vec<ThemeConfig> = self
            .themes
            .values()
            .filter(|t| !is_builtin_id(&t.id))
            .cloned()
            .collect();
        custom.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
        out.extend(custom);
        out
    }

    /// The theme if it can be edited, or an unsaved copy with a free name if it's built in.
    pub fn editable(&self, theme: &ThemeConfig) -> ThemeConfig {
        if !is_builtin_id(&theme.id) {
            return theme.clone();
        }
        let mut copy = theme.clone();
        for n in 1.. {
            let number = if n == 1 { String::new() } else { format!("{n}") };
            copy.id = format!("{}-custom{number}", theme.id);
            copy.name = format!("{} Custom {number}", theme.name).trim().into();
            if !self.themes.contains_key(&copy.id) {
                break;
            }
        }
        copy
    }

    /// Saves a copy of the active theme as `name`, with an ID made from it.
    pub fn create(&mut self, name: &str) -> Result<ThemeConfig, ThemeError> {
        let words: Vec<String> = name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        if words.is_empty() {
            return Err(ThemeError::InvalidName(
                "use at least one letter from a to z or a digit, as the ID is made from them".into(),
            ));
        }
        let mut id = words.join("-");
        id.truncate(64);
        self.save_edited(ThemeConfig { id, name: name.into(), ..self.active_theme() }, "")
    }

    pub fn upsert(&mut self, config: ThemeConfig) -> Result<ThemeConfig, ThemeError> {
        let normalized = config.validate_and_normalize()?;
        let json = normalized.to_json_pretty()?;
        let dir = self.themes_dir();
        fs::create_dir_all(&dir).map_err(|e| ThemeError::Io(e.to_string()))?;
        let path = dir.join(format!("{}.json", normalized.id));
        fs::write(&path, json).map_err(|e| ThemeError::Io(e.to_string()))?;
        self.themes.insert(normalized.id.clone(), normalized.clone());
        Ok(normalized)
    }

    /// Saves an edited theme. It can only replace `loaded_id`, the theme it was loaded from.
    pub fn save_edited(&mut self, theme: ThemeConfig, loaded_id: &str) -> Result<ThemeConfig, ThemeError> {
        let theme = theme.validate_and_normalize()?;
        if theme.id != loaded_id && self.themes.contains_key(&theme.id) {
            return Err(ThemeError::IdTaken(theme.id));
        }
        self.upsert(theme)
    }

    pub fn import_json(&mut self, raw: &str) -> Result<ThemeConfig, ThemeError> {
        let cfg = ThemeConfig::from_json_str(raw)?;
        self.upsert(cfg)
    }

    pub fn apply(&mut self, id: &str) -> Result<ThemeConfig, ThemeError> {
        let Some(cfg) = self.themes.get(id).cloned() else {
            return Err(ThemeError::NotFound(id.to_string()));
        };
        fs::create_dir_all(&self.config_dir).map_err(|e| ThemeError::Io(e.to_string()))?;
        let active_path = self.config_dir.join("active_theme.txt");
        fs::write(&active_path, &cfg.id).map_err(|e| ThemeError::Io(e.to_string()))?;
        self.active_id = cfg.id.clone();
        Ok(cfg)
    }

    pub fn delete(&mut self, id: &str) -> Result<(), ThemeError> {
        let valid_id = validate_id(id)?;
        if is_builtin_id(&valid_id) {
            return Err(ThemeError::CannotDeleteBuiltin(valid_id));
        }
        if self.themes.remove(&valid_id).is_none() {
            return Err(ThemeError::NotFound(valid_id));
        }
        let path = self.themes_dir().join(format!("{valid_id}.json"));
        let _ = fs::remove_file(path);
        if self.active_id == valid_id {
            let _ = self.apply(DEFAULT_THEME_ID);
        }
        Ok(())
    }

    pub fn to_synced_entries(&self) -> Vec<anchor_core::SyncedThemeEntry> {
        self.list()
            .into_iter()
            .filter_map(|t| {
                let json = t.to_json_compact().ok()?;
                Some(anchor_core::SyncedThemeEntry {
                    id: t.id,
                    name: t.name,
                    json,
                })
            })
            .collect()
    }

    /// Safely validate every entry from a remote `ThemeCatalog` and upsert into the local store.
    /// Invalid entries are ignored without panicking. Returns number of themes newly added/updated.
    pub fn merge_remote_entries(&mut self, entries: &[anchor_core::SyncedThemeEntry]) -> usize {
        let mut changed = 0usize;
        for entry in entries {
            let Ok(cfg) = ThemeConfig::from_json_str(&entry.json) else {
                continue;
            };
            if self.themes.get(&cfg.id) == Some(&cfg) {
                continue;
            }
            if self.upsert(cfg).is_ok() {
                changed += 1;
            }
        }
        changed
    }
}

/// Reads or changes the themes, then redraws with the active one.
pub fn with_store<T>(f: impl FnOnce(&mut ThemeStore) -> Result<T, String>) -> Result<T, String> {
    let mut store = global_store().write().map_err(|_| "theme store lock poisoned")?;
    let result = f(&mut store);
    set_active_palette(&store.active_theme());
    result
}

/// Tells the window and connected phones that the themes changed.
pub fn publish(core: &anchor_core::AnchorCore, rt: &tokio::runtime::Handle) {
    let (entries, active_id) = synced_catalog_snapshot();
    core.themes.set_local_catalog(entries, active_id);
    let themes = core.themes.clone();
    rt.spawn(async move {
        let _ = themes.push_catalog_to_all().await;
    });
}

/// Initialize the global desktop theme store from `~/.config/anchor/v2` and
/// activate the persisted theme.
pub fn init_from_config_dir(config_dir: &Path) {
    let store = ThemeStore::load_from_dir(config_dir.to_path_buf());
    let active = store.active_theme();
    set_active_palette(&active);
    let _ = GLOBAL_STORE.set(RwLock::new(store));
}

fn global_store() -> &'static RwLock<ThemeStore> {
    GLOBAL_STORE.get_or_init(|| {
        let dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("anchor")
            .join("v2");
        let store = ThemeStore::load_from_dir(dir);
        set_active_palette(&store.active_theme());
        RwLock::new(store)
    })
}

pub fn list_themes() -> Vec<ThemeConfig> {
    global_store()
        .read()
        .map(|s| s.list())
        .unwrap_or_else(|_| builtin_themes())
}

pub fn active_theme_id() -> String {
    global_store()
        .read()
        .map(|s| s.active_id().to_string())
        .unwrap_or_else(|_| DEFAULT_THEME_ID.to_string())
}

pub fn apply_theme(id: &str) -> Result<ThemeConfig, ThemeError> {
    let cfg = {
        let mut store = global_store()
            .write()
            .map_err(|_| ThemeError::Io("theme store lock poisoned".into()))?;
        store.apply(id)?
    };
    set_active_palette(&cfg);
    Ok(cfg)
}

/// Saves an edited theme and uses it. See [`ThemeStore::save_edited`].
pub fn save_edited_theme(theme: ThemeConfig, loaded_id: &str) -> Result<ThemeConfig, ThemeError> {
    let applied = {
        let mut store = global_store()
            .write()
            .map_err(|_| ThemeError::Io("theme store lock poisoned".into()))?;
        let saved = store.save_edited(theme, loaded_id)?;
        store.apply(&saved.id)?
    };
    set_active_palette(&applied);
    Ok(applied)
}

/// See [`ThemeStore::editable`].
pub fn editable_theme(theme: &ThemeConfig) -> ThemeConfig {
    global_store().read().map(|s| s.editable(theme)).unwrap_or_else(|_| theme.clone())
}

pub fn import_theme_json(raw: &str) -> Result<ThemeConfig, ThemeError> {
    let (saved, is_active) = {
        let mut store = global_store()
            .write()
            .map_err(|_| ThemeError::Io("theme store lock poisoned".into()))?;
        let saved = store.import_json(raw)?;
        let is_active = store.active_id() == saved.id;
        (saved, is_active)
    };
    if is_active {
        set_active_palette(&saved);
    }
    Ok(saved)
}

pub fn delete_theme(id: &str) -> Result<(), ThemeError> {
    let active = {
        let mut store = global_store()
            .write()
            .map_err(|_| ThemeError::Io("theme store lock poisoned".into()))?;
        store.delete(id)?;
        store.active_theme()
    };
    set_active_palette(&active);
    Ok(())
}

pub fn synced_catalog_snapshot() -> (Vec<anchor_core::SyncedThemeEntry>, String) {
    global_store()
        .read()
        .map(|s| (s.to_synced_entries(), s.active_id().to_string()))
        .unwrap_or_else(|_| (Vec::new(), DEFAULT_THEME_ID.to_string()))
}

pub fn merge_remote_catalog(entries: &[anchor_core::SyncedThemeEntry]) -> usize {
    let (changed, active) = match global_store().write() {
        Ok(mut store) => {
            let changed = store.merge_remote_entries(entries);
            (changed, store.active_theme())
        }
        Err(_) => return 0,
    };
    if changed > 0 {
        set_active_palette(&active);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_theme(id: &str, name: &str, accent: &str) -> ThemeConfig {
        let mut t = builtin_themes()[0].clone();
        t.id = id.into();
        t.name = name.into();
        t.colors.accent = accent.into();
        t
    }

    #[test]
    fn valid_theme_round_trip_and_normalizes_hex_uppercase() {
        let raw = r##"{
            "schema_version": 1,
            "id": "ocean-slate",
            "name": "  Ocean Slate  ",
            "colors": {
                "bg": "#1a2b3c",
                "surface": "#233445",
                "border": "#344556",
                "accent": "#5b9bea",
                "accent_hover": "#73aef0",
                "connected": "#a3be8c",
                "danger": "#bf616a",
                "warning": "#ebcb8b",
                "text_primary": "#eceff4",
                "text_secondary": "#e5e9f0",
                "text_muted": "#d8dee9"
            }
        }"##;
        let parsed = ThemeConfig::from_json_str(raw).expect("valid theme");
        assert_eq!(parsed.id, "ocean-slate");
        assert_eq!(parsed.name, "Ocean Slate");
        assert_eq!(parsed.colors.bg, "#1A2B3C");
        assert_eq!(parsed.colors.accent, "#5B9BEA");
        assert_eq!(parsed.colors.icon, "#5B9BEA");
        assert_eq!(ActivePalette::from_config(&parsed).icon, 0x5B9BEA);

        let serialized = parsed.to_json_pretty().expect("serialize");
        let reparsed = ThemeConfig::from_json_str(&serialized).expect("reparse");
        assert_eq!(reparsed, parsed);

        let mut custom_icon = parsed.clone();
        custom_icon.colors.icon = "#ff5500".into();
        let normalized_icon = custom_icon.validate_and_normalize().expect("valid icon");
        assert_eq!(normalized_icon.colors.icon, "#FF5500");
        assert_eq!(ActivePalette::from_config(&normalized_icon).icon, 0xFF5500);
    }

    #[test]
    fn saving_an_edited_theme_only_replaces_the_one_it_was_loaded_from() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ThemeStore::load_from_dir(dir.path().into());
        let nord = store.get("anchor-nord").unwrap();
        // Two copies started before either is saved, as in the window and the command line.
        let first = store.editable(&nord);
        let mut second = store.editable(&nord);
        assert_eq!(first.id, second.id);
        store.save_edited(first.clone(), &nord.id).unwrap();
        second.colors.accent = "#112233".into();
        assert_eq!(
            store.save_edited(second.clone(), &nord.id),
            Err(ThemeError::IdTaken(first.id.clone()))
        );
        assert_eq!(store.get(&first.id), Some(first.clone()));

        second.id = store.editable(&nord).id;
        store.save_edited(second.clone(), &nord.id).unwrap();
        // Loading a copy again edits it in place.
        let mut again = store.editable(&second);
        assert_eq!(again.id, second.id);
        again.colors.accent = "#445566".into();
        store.save_edited(again.clone(), &second.id).unwrap();
        assert_eq!(store.get(&second.id), Some(again));
        assert_eq!(store.get(&first.id), Some(first));
    }

    #[test]
    fn invalid_hex_colors_are_rejected() {
        for bad in ["#123", "2E3440", "#GGGGGG", "#12345678", "", "#2E344"] {
            let t = sample_theme("bad-hex", "Bad Hex", bad);
            let err = t.validate_and_normalize().unwrap_err();
            assert!(
                matches!(err, ThemeError::InvalidColor { field: "accent", .. }),
                "expected InvalidColor for '{bad}', got {err:?}"
            );
        }
    }

    #[test]
    fn path_traversal_and_bad_ids_are_rejected() {
        for bad_id in [
            "../etc/passwd",
            "..\\evil",
            "foo/bar",
            "-leading-dash",
            "_leading_under",
            "UpperCase",
            "has space",
            "",
            &"a".repeat(65),
        ] {
            let t = sample_theme(bad_id, "Evil", "#5B9BEA");
            let err = t.validate_and_normalize().unwrap_err();
            assert!(
                matches!(err, ThemeError::InvalidId(_)),
                "expected InvalidId for '{bad_id}', got {err:?}"
            );
        }
    }

    #[test]
    fn oversized_json_is_rejected_before_parsing() {
        let huge = " ".repeat(MAX_THEME_JSON_BYTES + 1);
        let err = ThemeConfig::from_json_str(&huge).unwrap_err();
        assert!(matches!(err, ThemeError::Oversized { .. }));
    }

    #[test]
    fn unsupported_schema_version_is_rejected() {
        let mut t = sample_theme("future-theme", "Future", "#5B9BEA");
        t.schema_version = 99;
        let err = t.validate_and_normalize().unwrap_err();
        assert_eq!(err, ThemeError::UnsupportedSchemaVersion(99));
    }

    #[test]
    fn duplicate_id_upserts_in_place_without_creating_duplicates() {
        let tmp = std::env::temp_dir().join(format!(
            "anchor_theme_store_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let mut store = ThemeStore::load_from_dir(tmp.clone());
        let initial_count = store.list().len();

        let first = sample_theme("my-custom", "My Custom v1", "#112233");
        store.upsert(first).expect("insert v1");
        assert_eq!(store.list().len(), initial_count + 1);

        let second = sample_theme("my-custom", "My Custom v2", "#445566");
        store.upsert(second.clone()).expect("upsert v2");
        assert_eq!(store.list().len(), initial_count + 1);
        assert_eq!(store.get("my-custom").unwrap().name, "My Custom v2");
        assert_eq!(store.get("my-custom").unwrap().colors.accent, "#445566");

        // Reload from disk and verify persistence + active theme.
        store.apply("my-custom").expect("apply");
        let reloaded = ThemeStore::load_from_dir(tmp.clone());
        assert_eq!(reloaded.active_id(), "my-custom");
        assert_eq!(reloaded.get("my-custom").unwrap(), second);

        // Built-in theme cannot be deleted, custom theme can.
        assert!(matches!(
            store.delete("anchor-nord"),
            Err(ThemeError::CannotDeleteBuiltin(_))
        ));
        store.delete("my-custom").expect("delete custom");
        assert_eq!(store.active_id(), DEFAULT_THEME_ID);
        assert!(store.get("my-custom").is_none());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn merge_remote_entries_ignores_invalid_and_upserts_valid() {
        let tmp = std::env::temp_dir().join(format!(
            "anchor_theme_merge_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let mut store = ThemeStore::load_from_dir(tmp.clone());

        let valid_theme = sample_theme("phone-solar", "Phone Solar", "#FF8800");
        let entries = vec![
            anchor_core::SyncedThemeEntry {
                id: "../evil".into(),
                name: "Evil".into(),
                json: r#"{"schema_version":1,"id":"../evil","name":"Evil","colors":{}}"#.into(),
            },
            anchor_core::SyncedThemeEntry {
                id: "phone-solar".into(),
                name: "Phone Solar".into(),
                json: valid_theme.to_json_compact().unwrap(),
            },
        ];
        let merged = store.merge_remote_entries(&entries);
        assert_eq!(merged, 1);
        assert_eq!(store.get("phone-solar").unwrap(), valid_theme);

        let _ = fs::remove_dir_all(&tmp);
    }
}

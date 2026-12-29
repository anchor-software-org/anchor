//! Loads the fonts Anchor draws with, and any other system font only once a
//! character needs it. GPUI would otherwise open every installed font before
//! showing a window.

use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeSet, HashSet},
    ffi::{CStr, OsStr},
    fs::{self, File},
    io::{self, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
    rc::Rc,
};

use fontconfig_sys::{constants::*, *};
use gpui::{App, Application, FallbackFontClass, MissingGlyph};

const MONOSPACE: &CStr = c"IBM Plex Mono";

/// IBM Plex Sans, then the families GPUI tries when it's missing, in its order.
const PROPORTIONAL: [&CStr; 9] = [
    c"IBM Plex Sans",
    c"Helvetica",
    c"Segoe UI",
    c"Ubuntu",
    c"Adwaita Sans",
    c"Cantarell",
    c"Noto Sans",
    c"DejaVu Sans",
    c"Arial",
];

const EMOJI: [&str; 4] = [
    "/usr/share/fonts/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf",
    "/run/current-system/sw/share/fonts/noto/NotoColorEmoji.ttf",
];

/// The font files to load at launch, or none when GPUI has loaded every font itself.
pub struct StartupFonts(BTreeSet<PathBuf>);

/// Creates the GPUI application. Call it before starting any thread, because it
/// changes an environment variable for a moment.
pub fn application() -> (Application, StartupFonts) {
    let mut fonts = bundled_fonts();
    if fonts.is_empty() {
        fonts = PROPORTIONAL
            .into_iter()
            .map(family_files)
            .find(|files| !files.is_empty())
            .unwrap_or_default();
        if !fonts.is_empty() {
            fonts.extend(family_files(MONOSPACE));
        }
    }
    let app = if fonts.is_empty() {
        gpui_platform::application()
    } else {
        without_system_fonts(gpui_platform::application)
    };
    let emoji = std::env::var_os("ANCHOR_EMOJI_FONT").map(PathBuf::from);
    fonts.extend(emoji.into_iter().chain(EMOJI.map(PathBuf::from)).find(|path| path.exists()));
    (app, StartupFonts(fonts))
}

fn bundled_fonts() -> BTreeSet<PathBuf> {
    let Some(entries) = std::env::var_os("ANCHOR_FONT_DIR").and_then(|dir| fs::read_dir(dir).ok())
    else {
        return BTreeSet::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().and_then(OsStr::to_str).unwrap_or("");
            (name.starts_with("IBMPlexSans-") || name.starts_with("IBMPlexMono-"))
                && (name.ends_with(".otf") || name.ends_with(".ttf"))
        })
        .collect()
}

/// GPUI reads the font folders from the file `FONTCONFIG_FILE` names. This one
/// lists only a folder that doesn't exist; with no folder at all it uses its own list.
fn without_system_fonts<T>(create: impl FnOnce() -> T) -> T {
    let config = tempfile::NamedTempFile::new().and_then(|mut file| {
        file.write_all(b"<fontconfig><dir>/nonexistent</dir></fontconfig>")?;
        Ok(file)
    });
    let Ok(config) = config else {
        return create();
    };
    let previous = std::env::var_os("FONTCONFIG_FILE");
    // SAFETY: no other thread is using the environment yet.
    unsafe { std::env::set_var("FONTCONFIG_FILE", config.path()) };
    let created = create();
    // SAFETY: GPUI's new threads are still waiting for work.
    unsafe {
        match previous {
            Some(previous) => std::env::set_var("FONTCONFIG_FILE", previous),
            None => std::env::remove_var("FONTCONFIG_FILE"),
        }
    }
    created
}

impl StartupFonts {
    /// Loads these fonts, then a system font whenever a character isn't in any loaded one.
    pub fn load(self, cx: &App) {
        let loaded = Rc::new(RefCell::new(HashSet::new()));
        add_fonts(self.0, &mut loaded.borrow_mut(), cx);
        cx.on_missing_glyphs(move |missing, cx| {
            let missing = missing.to_vec();
            let loaded = loaded.clone();
            cx.spawn(async move |cx| {
                let files = cx
                    .background_executor()
                    .spawn(async move { missing.iter().flat_map(covering_fonts).collect() })
                    .await;
                cx.update(|cx| {
                    if add_fonts(files, &mut loaded.borrow_mut(), cx) {
                        cx.refresh_windows();
                    }
                });
            })
            .detach();
        })
        .detach();
    }
}

/// Returns whether any of these fonts is new.
fn add_fonts(files: BTreeSet<PathBuf>, loaded: &mut HashSet<PathBuf>, cx: &App) -> bool {
    let fonts: Vec<_> = files
        .into_iter()
        .filter(|path| loaded.insert(path.clone()))
        .filter_map(|path| map_font(&path).ok())
        .collect();
    !fonts.is_empty() && cx.text_system().add_fonts(fonts).is_ok()
}

/// Maps a font for as long as Anchor runs, so only the parts that are used take memory.
fn map_font(path: &Path) -> io::Result<Cow<'static, [u8]>> {
    let file = File::open(path)?;
    // SAFETY: packages replace font files rather than writing over them.
    let map = unsafe { memmap2::Mmap::map(&file)? };
    Ok(Cow::Borrowed(&**Box::leak(Box::new(map))))
}

fn family_files(family: &CStr) -> BTreeSet<PathBuf> {
    // SAFETY: every object is created here, checked by fontconfig, and freed once.
    unsafe {
        let pattern = FcPatternCreate();
        FcPatternAddString(pattern, FC_FAMILY.as_ptr(), family.as_ptr().cast());
        let objects = FcObjectSetCreate();
        FcObjectSetAdd(objects, FC_FILE.as_ptr());
        let found = FcFontList(null_mut(), pattern, objects);
        let files = patterns(found).iter().filter_map(|&font| file(font)).collect();
        if !found.is_null() {
            FcFontSetDestroy(found);
        }
        FcObjectSetDestroy(objects);
        FcPatternDestroy(pattern);
        files
    }
}

/// The best system font that has every character of `missing`, in regular and bold.
fn covering_fonts(missing: &MissingGlyph) -> BTreeSet<PathBuf> {
    let text = missing.grapheme();
    let emoji = text.chars().any(|c| c >= '\u{1f000}' || c == '\u{fe0f}');
    let family = match missing.font_class() {
        _ if emoji => c"emoji",
        FallbackFontClass::Proportional => c"sans-serif",
        FallbackFontClass::Monospace => c"monospace",
    };
    [FC_WEIGHT_REGULAR, FC_WEIGHT_BOLD]
        .into_iter()
        .filter_map(|weight| covering_font(text, family, weight))
        .collect()
}

fn covering_font(text: &str, family: &CStr, weight: i32) -> Option<PathBuf> {
    // Joiners and variation selectors shape the characters around them.
    let wanted = || {
        text.chars()
            .filter(|c| !matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}'))
            .map(u32::from)
    };
    wanted().next()?;
    // SAFETY: every object is created here, checked by fontconfig, and freed once.
    unsafe {
        let pattern = FcPatternCreate();
        let charset = FcCharSetCreate();
        for character in wanted() {
            FcCharSetAddChar(charset, character);
        }
        FcPatternAddCharSet(pattern, FC_CHARSET.as_ptr(), charset);
        FcPatternAddString(pattern, FC_FAMILY.as_ptr(), family.as_ptr().cast());
        FcPatternAddInteger(pattern, FC_WEIGHT.as_ptr(), weight);
        FcConfigSubstitute(null_mut(), pattern, FcMatchPattern);
        FcDefaultSubstitute(pattern);

        let mut result = FcResultNoMatch;
        let sorted = FcFontSort(null_mut(), pattern, 0, null_mut(), &mut result);
        let path = patterns(sorted).iter().find_map(|&font| {
            let mut has = null_mut();
            if FcPatternGetCharSet(font, FC_CHARSET.as_ptr(), 0, &mut has) != FcResultMatch
                || !wanted().all(|character| FcCharSetHasChar(has, character) != 0)
            {
                return None;
            }
            file(font)
        });
        if !sorted.is_null() {
            FcFontSetSortDestroy(sorted);
        }
        FcCharSetDestroy(charset);
        FcPatternDestroy(pattern);
        path
    }
}

unsafe fn patterns<'a>(set: *mut FcFontSet) -> &'a [*mut FcPattern] {
    // SAFETY: the caller got `set` from fontconfig and frees it after using this.
    unsafe {
        match set.as_ref() {
            Some(set) if set.nfont > 0 => std::slice::from_raw_parts(set.fonts, set.nfont as usize),
            _ => &[],
        }
    }
}

/// The font's file, if it's a kind GPUI can read.
unsafe fn file(font: *mut FcPattern) -> Option<PathBuf> {
    let mut path = null_mut();
    // SAFETY: the caller got `font` from fontconfig; the path is copied before it's freed.
    let path = unsafe {
        if FcPatternGetString(font, FC_FILE.as_ptr(), 0, &mut path) != FcResultMatch {
            return None;
        }
        PathBuf::from(OsStr::from_bytes(CStr::from_ptr(path.cast()).to_bytes()))
    };
    let kind = path.extension()?.to_ascii_lowercase();
    ["ttf", "ttc", "otf", "otc"].iter().any(|ext| kind == *ext).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_no_font_has_finds_nothing() {
        for text in ["\u{10fffe}", "\u{200d}", ""] {
            assert_eq!(covering_font(text, c"sans-serif", FC_WEIGHT_REGULAR), None);
        }
    }
}

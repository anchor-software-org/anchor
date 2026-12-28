//! Covers for the song playing on this computer, sized for sending to a phone.

use std::{fs, io::Cursor, path::PathBuf, time::Duration};

use anchor_sdk::media::MAX_ARTWORK_JPEG_BYTES;
use image::{ImageReader, codecs::jpeg::JpegEncoder};
use tokio::task::{JoinHandle, spawn_blocking};

const MAX_SOURCE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SIDE: u32 = 512;

/// The current song's cover, loaded once per link.
#[derive(Default)]
pub struct AlbumArt {
    url: String,
    pub jpeg: Vec<u8>,
    loading: Option<JoinHandle<Vec<u8>>>,
}

impl AlbumArt {
    pub fn follow(&mut self, url: &str) {
        if self.url == url {
            return;
        }
        self.url = url.into();
        self.jpeg.clear();
        let url = self.url.clone();
        self.loading = (!url.is_empty()).then(|| {
            spawn_blocking(move || {
                load(&url).unwrap_or_else(|e| {
                    log::warn!("Couldn't load album art: {e}");
                    Vec::new()
                })
            })
        });
    }

    /// Resolves when a cover finishes loading. Never resolves if none is.
    pub async fn loaded(&mut self) {
        match &mut self.loading {
            Some(task) => {
                self.jpeg = task.await.unwrap_or_default();
                self.loading = None;
            }
            None => std::future::pending().await,
        }
    }
}

fn load(url: &str) -> Result<Vec<u8>, String> {
    let bytes = if url.starts_with("https://") {
        anchor_core::http::get(url, MAX_SOURCE_BYTES, Duration::from_secs(15))
            .map_err(|e| e.to_string())?
    } else {
        let path = local_path(url).ok_or("unsupported link")?;
        let info = fs::metadata(&path).map_err(|e| e.to_string())?;
        if !info.is_file() || info.len() > MAX_SOURCE_BYTES {
            return Err("not a file, or too large".into());
        }
        fs::read(&path).map_err(|e| e.to_string())?
    };
    shrink(&bytes)
}

fn local_path(url: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest).as_bytes();
    let mut path = Vec::with_capacity(rest.len());
    let mut i = 0;
    while i < rest.len() {
        let hex = (rest[i] == b'%')
            .then(|| rest.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        path.push(hex.unwrap_or(rest[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    path.starts_with(b"/").then(|| std::ffi::OsString::from_vec(path).into())
}

fn shrink(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut image = reader.decode().map_err(|e| e.to_string())?;
    if image.width().max(image.height()) > MAX_SIDE {
        image = image.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    let image = image.to_rgb8();
    for quality in [85, 60, 30] {
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&image)
            .map_err(|e| e.to_string())?;
        if jpeg.len() <= MAX_ARTWORK_JPEG_BYTES {
            return Ok(jpeg);
        }
    }
    Err("too large to send".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn loads_a_local_cover_once_and_clears_it_for_the_next_song() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my cover.png");
        image::RgbaImage::from_fn(1000, 500, |x, y| image::Rgba([x as u8, y as u8, 9, 200]))
            .save(&file)
            .unwrap();
        let url = format!("file://{}", file.display()).replace(' ', "%20");

        let mut art = AlbumArt::default();
        art.follow(&url);
        assert!(art.jpeg.is_empty());
        art.loaded().await;
        let sent = image::load_from_memory(&art.jpeg).unwrap();
        assert_eq!((sent.width(), sent.height()), (512, 256));
        assert!(art.jpeg.starts_with(&[0xFF, 0xD8]) && art.jpeg.len() <= MAX_ARTWORK_JPEG_BYTES);

        art.follow(&url);
        assert!(art.loading.is_none(), "the same cover isn't loaded again");
        art.follow("");
        assert!(art.jpeg.is_empty() && art.loading.is_none());
    }

    #[test]
    fn bad_covers_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("junk.jpg"), "not an image").unwrap();
        let base = format!("file://{}", dir.path().display());
        for url in [
            format!("{base}/junk.jpg"),
            format!("{base}/missing.jpg"),
            base,
            "http://example.com/a.jpg".into(),
            "file://server/a.jpg".into(),
            "data:image/png;base64,AAAA".into(),
        ] {
            assert!(load(&url).is_err(), "{url}");
        }
    }
}

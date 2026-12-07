use crate::store::{Edit, Track};
use std::collections::BTreeMap;
use lofty::prelude::*;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use walkdir::WalkDir;

pub const EXTENSIONS: &[&str] = &["mp3", "flac", "m4a", "mp4", "aac", "ogg", "oga", "wav"];

pub struct Scan {
    pub tracks: Vec<Track>,
    pub failed: Vec<String>,
}

pub fn scan(folder: &Path, covers: &Path) -> Scan {
    let mut tracks = Vec::new();
    let mut failed = Vec::new();
    for entry in WalkDir::new(folder).follow_links(true) {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                failed.push(e.to_string());
                continue;
            }
        };
        if !entry.file_type().is_file() || !is_audio(entry.path()) {
            continue;
        }
        match read_track(entry.path(), covers) {
            Ok(track) => tracks.push(track),
            Err(e) => failed.push(format!("{}: {e}", entry.path().display())),
        }
    }
    Scan { tracks, failed }
}

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn read_track(path: &Path, covers: &Path) -> Result<Track, String> {
    let tagged = lofty::read_from_path(path).map_err(|e| e.to_string())?;
    let duration = tagged.properties().duration().as_secs_f64();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let text = |value: Option<std::borrow::Cow<'_, str>>| {
        value
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    // Untagged files are common in personal libraries, so they get named after the file.
    let file_name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let title = text(tag.and_then(|t| t.title())).unwrap_or(file_name);
    let artist = text(tag.and_then(|t| t.artist())).unwrap_or_else(|| "Unknown artist".into());
    let album = text(tag.and_then(|t| t.album())).unwrap_or_default();

    let (cover, color) = match tag.and_then(|t| t.pictures().first()) {
        Some(picture) => {
            let (file, color) = save_cover(picture.data(), covers)?;
            (Some(file), color)
        }
        None => (None, None),
    };

    let path = path.to_string_lossy().into_owned();
    Ok(Track {
        id: path.clone(),
        path,
        title,
        artist,
        album,
        duration,
        cover,
        color,
    })
}

/// Covers are stored once per unique image, so an album's songs share one file.
pub fn save_cover(data: &[u8], covers: &Path) -> Result<(String, Option<String>), String> {
    let mut hasher = DefaultHasher::new();
    data.hash(&mut hasher);
    let ext = if data.starts_with(&[0xFF, 0xD8]) {
        "jpg"
    } else if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if data.len() > 12 && &data[8..12] == b"WEBP" {
        "webp"
    } else {
        "img"
    };
    let file = covers.join(format!("{:016x}.{ext}", hasher.finish()));
    if !file.exists() {
        fs::write(&file, data).map_err(|e| format!("Can't save cover art: {e}"))?;
    }
    // The webview may show formats the image crate can't decode, so no color is not an error.
    let color = image::load_from_memory(data).ok().map(|img| accent_color(&img));
    Ok((file.to_string_lossy().into_owned(), color))
}

/// Average color weighted toward vivid pixels, so grey borders don't wash out the glow.
fn accent_color(img: &image::DynamicImage) -> String {
    let small = img.thumbnail(24, 24).to_rgb8();
    let (mut r, mut g, mut b, mut total) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for p in small.pixels() {
        let [pr, pg, pb] = p.0.map(|c| c as f32 / 255.0);
        let max = pr.max(pg).max(pb);
        let min = pr.min(pg).min(pb);
        let weight = (max - min) * max + 0.02;
        r += pr * weight;
        g += pg * weight;
        b += pb * weight;
        total += weight;
    }
    let (r, g, b) = (r / total, g / total, b / total);
    // Lift dark covers so the glow stays visible on a black window.
    let lift = 0.85 / r.max(g).max(b).max(0.05);
    let to_byte = |c: f32| ((c * lift).clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", to_byte(r), to_byte(g), to_byte(b))
}

/// Adds new songs and refreshes known ones. Returns how many were new.
pub fn merge(existing: &mut Vec<Track>, found: Vec<Track>) -> usize {
    let mut added = 0;
    for track in found {
        match existing.iter_mut().find(|t| t.id == track.id) {
            Some(old) => *old = track,
            None => {
                existing.push(track);
                added += 1;
            }
        }
    }
    sort(existing);
    added
}

/// Puts your own titles, artists and pictures over what the files say.
pub fn apply_edits(tracks: &mut [Track], edits: &BTreeMap<String, Edit>) {
    for track in tracks {
        let Some(edit) = edits.get(&track.id) else { continue };
        if let Some(title) = &edit.title {
            track.title = title.clone();
        }
        if let Some(artist) = &edit.artist {
            track.artist = artist.clone();
        }
        if edit.cover.is_some() {
            track.cover = edit.cover.clone();
            track.color = edit.color.clone();
        }
    }
}

pub fn sort(tracks: &mut [Track]) {
    tracks.sort_by_cached_key(|t| {
        (
            t.artist.to_lowercase(),
            t.album.to_lowercase(),
            t.title.to_lowercase(),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, artist: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            path: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            duration: 1.0,
            cover: None,
            color: None,
        }
    }

    #[test]
    fn merge_counts_only_new_songs_and_sorts() {
        let mut lib = vec![track("b.mp3", "Zed", "B")];
        let added = merge(
            &mut lib,
            vec![track("b.mp3", "Zed", "B2"), track("a.mp3", "Abba", "A")],
        );
        assert_eq!(added, 1);
        assert_eq!(lib[0].id, "a.mp3");
        assert_eq!(lib[1].title, "B2");
    }

    #[test]
    fn only_audio_extensions_count() {
        assert!(is_audio(Path::new("x/Song.FLAC")));
        assert!(!is_audio(Path::new("x/cover.jpg")));
        assert!(!is_audio(Path::new("x/noext")));
    }

    #[test]
    fn accent_color_prefers_vivid_pixels() {
        let mut img = image::RgbImage::from_pixel(10, 10, image::Rgb([128, 128, 128]));
        for x in 0..3 {
            img.put_pixel(x, 0, image::Rgb([255, 0, 0]));
        }
        let hex = accent_color(&image::DynamicImage::ImageRgb8(img));
        let red = u8::from_str_radix(&hex[1..3], 16).unwrap();
        let green = u8::from_str_radix(&hex[3..5], 16).unwrap();
        assert!(red > green + 40, "{hex}");
    }
}


use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use crate::effects::Effects;
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub cover: Option<String>,
    pub color: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Library {
    pub folders: Vec<String>,
    /// Songs added one by one rather than with a folder.
    pub files: Vec<String>,
    pub tracks: Vec<Track>,
    /// Your own title, artist or picture for a song, by song id. Kept apart from the file's
    /// tags so a rescan never loses them and the files themselves are never changed.
    pub edits: BTreeMap<String, Edit>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Edit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// A song that's in a playlist but not in your music folders. Songs pasted from Spotify
/// links also carry Spotify's cover art.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct MissingTrack {
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Spotify track id, so the song can be played through the Spotify app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotify: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub tracks: Vec<String>,
    #[serde(default)]
    pub missing: Vec<MissingTrack>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Collection {
    pub liked: Vec<String>,
    pub liked_missing: Vec<MissingTrack>,
    pub playlists: Vec<Playlist>,
    pub recent: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub volume: f32,
    pub theme: String,
    pub look: Look,
    pub effects: Effects,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 0.8,
            theme: "dark".into(),
            look: Look::default(),
            effects: Effects::default(),
        }
    }
}

/// Everything the Customize panel changes. The window checks the values; the app only stores them.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Look {
    /// "auto" takes the color from the cover; otherwise a "#rrggbb" color.
    pub accent: String,
    /// How strongly the cover is blurred behind pages, 0 to 100.
    pub blur: u8,
    pub visuals: bool,
    /// "hills", "bars" or "rings" in full screen.
    pub style: String,
    pub motion: bool,
    pub compact: bool,
    pub lyrics: bool,
    /// Seconds the lyrics run early (positive) or late (negative), set with the sync buttons.
    pub lyrics_offset: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            accent: "auto".into(),
            blur: 70,
            visuals: true,
            style: "hills".into(),
            motion: true,
            compact: false,
            lyrics: false,
            lyrics_offset: 0.0,
        }
    }
}

/// A missing file means a fresh start; a file that exists but can't be parsed is an error,
/// so a damaged library is never silently replaced by an empty one.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| format!("{} is damaged: {e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("Can't read {}: {e}", path.display())),
    }
}

/// Writes to a temp file first so a crash mid-write can't leave half a file behind.
pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| format!("Can't write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("Can't save {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_loads_defaults() {
        let dir = std::env::temp_dir().join("openmusic-store-missing");
        let settings: Settings = load(&dir.join("nope.json")).unwrap();
        assert_eq!(settings.theme, "dark");
    }

    #[test]
    fn damaged_file_is_an_error() {
        let dir = std::env::temp_dir().join("openmusic-store-damaged");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("collection.json");
        fs::write(&path, "{ not json").unwrap();
        assert!(load::<Collection>(&path).is_err());
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = std::env::temp_dir().join("openmusic-store-roundtrip");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("collection.json");
        let mut c = Collection::default();
        c.liked.push("a.mp3".into());
        save(&path, &c).unwrap();
        let back: Collection = load(&path).unwrap();
        assert_eq!(back.liked, vec!["a.mp3".to_string()]);
    }
}

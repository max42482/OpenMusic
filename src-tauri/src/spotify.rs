//! Reads the JSON files from Spotify's "Download your data" and matches songs to local files.
//! The export format isn't documented field by field, so songs are found by their key names
//! wherever they appear instead of relying on one exact layout.

use crate::store::{MissingTrack, Track};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Song {
    pub title: String,
    pub artist: String,
    /// Spotify track id, when the export includes the song's URI.
    pub spotify: Option<String>,
}

#[derive(Debug, Default)]
pub struct ImportedList {
    pub name: String,
    pub songs: Vec<Song>,
}

#[derive(Debug, Default)]
pub struct Export {
    pub playlists: Vec<ImportedList>,
    pub liked: Vec<Song>,
}

impl Export {
    pub fn is_empty(&self) -> bool {
        self.playlists.is_empty() && self.liked.is_empty()
    }

    /// `file_stem` names a playlist when a file is just a bare list of songs.
    pub fn absorb(&mut self, value: &Value, file_stem: &str) {
        if let Some(lists) = value.get("playlists").and_then(Value::as_array) {
            for list in lists {
                let name = list
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Imported playlist")
                    .to_string();
                let songs = list
                    .get("items")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().filter_map(song_from).collect())
                    .unwrap_or_default();
                self.playlists.push(ImportedList { name, songs });
            }
        }
        if let Some(tracks) = value.get("tracks").and_then(Value::as_array) {
            self.liked.extend(tracks.iter().filter_map(song_from));
        }
        if let Some(items) = value.as_array() {
            let songs: Vec<Song> = items.iter().filter_map(song_from).collect();
            if !songs.is_empty() {
                self.playlists.push(ImportedList {
                    name: file_stem.to_string(),
                    songs,
                });
            }
        }
    }
}

fn song_from(value: &Value) -> Option<Song> {
    let obj = value.as_object()?;
    // Playlist items wrap the song in a "track" object (episodes have it set to null).
    if let Some(inner) = obj.get("track").filter(|v| v.is_object()) {
        return song_from(inner);
    }
    let title = first_str(obj, &["trackName", "track", "name", "master_metadata_track_name"])?;
    let artist = first_str(
        obj,
        &["artistName", "artist", "master_metadata_album_artist_name"],
    )
    .unwrap_or_default();
    let spotify = first_str(obj, &["trackUri", "uri", "spotify_track_uri"])
        .and_then(|uri| uri.strip_prefix("spotify:track:").map(str::to_string));
    Some(Song { title, artist, spotify })
}

fn first_str(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|k| obj.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_string)
}

/// Lowercases, drops bracketed extras like "(feat. X)" or "[Remastered]", a trailing
/// "- Remastered 2011" style suffix, and punctuation, so tags and Spotify names line up.
pub fn normalize(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut cut = lower.as_str();
    if let Some(pos) = cut.find(" - ") {
        let tail = &cut[pos..];
        if ["remaster", "version", "edit", "mono", "stereo", "mix"]
            .iter()
            .any(|w| tail.contains(w))
        {
            cut = &cut[..pos];
        }
    }
    let mut out = String::with_capacity(cut.len());
    let mut depth = 0u32;
    for c in cut.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn main_artist(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut end = lower.len();
    for sep in [",", ";", " & ", " feat", " ft.", " x ", " / "] {
        if let Some(pos) = lower.find(sep) {
            end = end.min(pos);
        }
    }
    normalize(&lower[..end])
}

pub struct Matcher {
    by_song: HashMap<String, String>,
    by_title: HashMap<String, Vec<String>>,
}

impl Matcher {
    pub fn new(tracks: &[Track]) -> Self {
        let mut by_song = HashMap::new();
        let mut by_title: HashMap<String, Vec<String>> = HashMap::new();
        for t in tracks {
            let title = normalize(&t.title);
            by_song
                .entry(format!("{title}|{}", main_artist(&t.artist)))
                .or_insert_with(|| t.id.clone());
            by_title.entry(title).or_default().push(t.id.clone());
        }
        Self { by_song, by_title }
    }

    /// Title and artist first; a title alone only counts when exactly one local song has it.
    pub fn find(&self, song: &Song) -> Option<String> {
        let title = normalize(&song.title);
        if let Some(id) = self
            .by_song
            .get(&format!("{title}|{}", main_artist(&song.artist)))
        {
            return Some(id.clone());
        }
        match self.by_title.get(&title) {
            Some(ids) if ids.len() == 1 => Some(ids[0].clone()),
            _ => None,
        }
    }

    pub fn resolve(&self, songs: &[Song]) -> (Vec<String>, Vec<MissingTrack>) {
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        for song in songs {
            match self.find(song) {
                Some(id) => {
                    if seen.insert(id.clone()) {
                        found.push(id);
                    }
                }
                None => missing.push(MissingTrack {
                    title: song.title.clone(),
                    artist: song.artist.clone(),
                    spotify: song.spotify.clone(),
                    ..MissingTrack::default()
                }),
            }
        }
        (found, missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn track(id: &str, title: &str, artist: &str) -> Track {
        Track {
            id: id.into(),
            path: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            duration: 200.0,
            cover: None,
            color: None,
        }
    }

    #[test]
    fn reads_playlist_and_library_files() {
        let mut export = Export::default();
        export.absorb(
            &json!({ "playlists": [{
                "name": "Night drive",
                "items": [
                    { "track": { "trackName": "Levels", "artistName": "Avicii", "albumName": "Levels", "trackUri": "spotify:track:4uLU6hMCjMI75M1A2tKUQC" } },
                    { "track": null, "episode": { "episodeName": "A podcast" } }
                ]
            }]}),
            "Playlist1",
        );
        export.absorb(
            &json!({ "tracks": [{ "artist": "Daft Punk", "album": "Discovery", "track": "One More Time" }] }),
            "YourLibrary",
        );
        assert_eq!(export.playlists.len(), 1);
        assert_eq!(export.playlists[0].name, "Night drive");
        assert_eq!(
            export.playlists[0].songs,
            vec![Song { title: "Levels".into(), artist: "Avicii".into(), spotify: Some("4uLU6hMCjMI75M1A2tKUQC".into()) }]
        );
        assert_eq!(export.liked[0].title, "One More Time");
    }

    #[test]
    fn unrelated_json_finds_nothing() {
        let mut export = Export::default();
        export.absorb(&json!({ "username": "someone", "country": "SE" }), "Userdata");
        assert!(export.is_empty());
    }

    #[test]
    fn normalize_strips_extras() {
        assert_eq!(normalize("Levels (Radio Edit)"), "levels");
        assert_eq!(normalize("Hey Jude - Remastered 2015"), "hey jude");
        assert_eq!(normalize("Rock & Roll - Live"), "rock roll live");
        assert_eq!(normalize("Läuft  [feat. X]"), "läuft");
    }

    #[test]
    fn matches_by_title_and_artist_then_unique_title() {
        let lib = vec![
            track("1", "Levels", "Avicii"),
            track("2", "Intro", "The xx"),
            track("3", "Intro", "M83"),
            track("4", "Strobe", "deadmau5"),
        ];
        let m = Matcher::new(&lib);
        let find = |t: &str, a: &str| m.find(&Song { title: t.into(), artist: a.into(), spotify: None });
        assert_eq!(find("Levels - Radio Edit", "Avicii").as_deref(), Some("1"));
        assert_eq!(find("Intro", "M83").as_deref(), Some("3"));
        assert_eq!(find("Intro", "Someone else"), None);
        assert_eq!(find("Strobe", "deadmau5, Kaskade").as_deref(), Some("4"));
        assert_eq!(find("Strobe", "Wrong Artist").as_deref(), Some("4"));
        assert_eq!(find("Not here", "Nobody"), None);
    }

    #[test]
    fn resolve_splits_found_and_missing_without_duplicates() {
        let lib = vec![track("1", "Levels", "Avicii")];
        let m = Matcher::new(&lib);
        let songs = vec![
            Song { title: "Levels".into(), artist: "Avicii".into(), spotify: None },
            Song { title: "Levels".into(), artist: "Avicii".into(), spotify: None },
            Song { title: "Gone".into(), artist: "Nobody".into(), spotify: Some("4uLU6hMCjMI75M1A2tKUQC".into()) },
        ];
        let (found, missing) = m.resolve(&songs);
        assert_eq!(found, vec!["1".to_string()]);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].title, "Gone");
        assert_eq!(missing[0].spotify.as_deref(), Some("4uLU6hMCjMI75M1A2tKUQC"));
    }
}

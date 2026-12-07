//! Turns pasted Spotify song links into titles and cover art, using Spotify's public
//! oEmbed endpoint (the one link previews use), so no Spotify login is needed.

use crate::library;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use ureq::tls::{TlsConfig, TlsProvider};
use ureq::Agent;

const ID_LEN: usize = 22;
const WORKERS: usize = 4;

/// Finds song ids in text copied from Spotify: `https://open.spotify.com/track/<id>`,
/// regional `/intl-de/track/<id>` links and `spotify:track:<id>` URIs. Keeps order, drops repeats.
pub fn track_ids(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for token in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let rest = if let Some(pos) = token.find("spotify:track:") {
            &token[pos + "spotify:track:".len()..]
        } else if token.contains("open.spotify.com") {
            match token.find("/track/") {
                Some(pos) => &token[pos + "/track/".len()..],
                None => continue,
            }
        } else {
            continue;
        };
        let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        if id.len() == ID_LEN && seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    ids
}

pub struct LinkedSong {
    pub id: String,
    pub title: String,
    pub cover: Option<String>,
    pub color: Option<String>,
}

#[derive(Deserialize)]
struct OEmbed {
    title: String,
    thumbnail_url: Option<String>,
}

// ring builds on Windows without extra tools (aws-lc needs NASM/CMake there). It lacks only
// post-quantum key exchange.
#[allow(deprecated)]
pub fn agent() -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

fn ok_body(mut response: ureq::http::Response<ureq::Body>, what: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.body_mut().read_to_string().unwrap_or_default();
    Err(format!("{what}: Spotify answered {status} {}", body.chars().take(200).collect::<String>()))
}

fn fetch_one(agent: &Agent, id: &str, covers: &Path) -> Result<LinkedSong, String> {
    let url = format!("https://open.spotify.com/oembed?url=https%3A%2F%2Fopen.spotify.com%2Ftrack%2F{id}");
    let response = agent
        .get(&url)
        .call()
        .map_err(|e| format!("Spotify didn't answer for song {id}: {e}"))?;
    let info: OEmbed = ok_body(response, &format!("Song {id}"))?
        .body_mut()
        .read_json()
        .map_err(|e| format!("Unexpected answer from Spotify for song {id}: {e}"))?;
    let (cover, color) = match info.thumbnail_url {
        Some(image_url) => {
            let (file, color) = download_cover(agent, &image_url, covers, &info.title)?;
            (Some(file), color)
        }
        None => (None, None),
    };
    Ok(LinkedSong {
        id: id.to_string(),
        title: info.title,
        cover,
        color,
    })
}

/// Saves a cover image next to the others and returns its file and main color.
pub fn download_cover(agent: &Agent, url: &str, covers: &Path, title: &str) -> Result<(String, Option<String>), String> {
    let response = agent
        .get(url)
        .call()
        .map_err(|e| format!("Can't download the cover of {title}: {e}"))?;
    let bytes = ok_body(response, &format!("Cover of {title}"))?
        .body_mut()
        .with_config()
        .limit(10_000_000)
        .read_to_vec()
        .map_err(|e| format!("Can't download the cover of {title}: {e}"))?;
    library::save_cover(&bytes, covers)
}

/// Looks up every id with a few requests in flight at once. Results keep the order of `ids`.
pub fn fetch(ids: &[String], covers: &Path) -> Vec<Result<LinkedSong, String>> {
    let agent = agent();
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<Result<LinkedSong, String>>>> =
        ids.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(ids.len()) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(id) = ids.get(i) else { break };
                let result = fetch_one(&agent, id, covers);
                *results[i].lock().unwrap_or_else(|p| p.into_inner()) = Some(result);
            });
        }
    });
    results
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|p| p.into_inner())
                .unwrap_or_else(|| Err("Song lookup didn't run".into()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_ids_in_copied_links() {
        let text = "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC?si=abc\r\n\
                    https://open.spotify.com/intl-de/track/0VjIjW4GlUZAMYd2vXMi3b\n\
                    spotify:track:4uLU6hMCjMI75M1A2tKUQC\n\
                    https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M\n\
                    https://open.spotify.com/track/tooshort";
        assert_eq!(
            track_ids(text),
            vec!["4uLU6hMCjMI75M1A2tKUQC".to_string(), "0VjIjW4GlUZAMYd2vXMi3b".to_string()]
        );
    }

    #[test]
    fn plain_text_has_no_ids() {
        assert!(track_ids("hello world").is_empty());
    }

    #[test]
    #[ignore = "talks to Spotify over the internet"]
    fn fetches_title_and_cover() {
        let dir = std::env::temp_dir().join("openmusic-links-test");
        std::fs::create_dir_all(&dir).unwrap();
        let results = fetch(&["4uLU6hMCjMI75M1A2tKUQC".to_string()], &dir);
        let song = results.into_iter().next().unwrap().unwrap();
        println!("{} {:?} {:?}", song.title, song.cover, song.color);
        assert!(!song.title.is_empty());
    }
}

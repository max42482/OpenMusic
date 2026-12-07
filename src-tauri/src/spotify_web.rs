//! Plays songs through the user's own Spotify app (Spotify Connect) with the Web API.
//! Spotify does the decoding and copy protection; OpenMusic only sends commands.
//! Login is Authorization Code with PKCE and the user's own Client ID, so no secret exists.

use crate::{links, store};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ureq::Agent;

pub const REDIRECT: &str = "http://127.0.0.1:43821/callback";
const LISTEN: &str = "127.0.0.1:43821";
const SCOPES: &str = "user-read-playback-state user-modify-playback-state user-read-currently-playing";
const API: &str = "https://api.spotify.com/v1";
const LOGIN_WAIT: Duration = Duration::from_secs(180);
const QUEUE_LIMIT: usize = 100;
const LAUNCH_WAIT: Duration = Duration::from_secs(25);

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Auth {
    client_id: String,
    access_token: String,
    refresh_token: String,
    expires_at: u64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    id: String,
    title: String,
    artist: String,
    image: Option<String>,
    playing: bool,
    position: f64,
    duration: f64,
    volume: Option<u64>,
}

/// A song from Spotify search.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub image: Option<String>,
    pub duration: f64,
}

pub enum Action {
    Pause,
    Resume,
    Next,
    Previous,
}

enum Method {
    Get,
    Put,
    Post,
}

pub struct Spotify {
    file: PathBuf,
    auth: Mutex<Option<Auth>>,
    agent: Agent,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn random_text(len: usize) -> Result<String, String> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).map_err(|e| format!("No secure random numbers available: {e}"))?;
    Ok(bytes
        .iter()
        .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
        .collect())
}

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reads `?a=1&b=2` from the first line of an HTTP request, if it asks for `/callback`.
fn callback_params(request_line: &str) -> Option<Vec<(String, String)>> {
    let target = request_line.split_whitespace().nth(1)?;
    let query = target.strip_prefix("/callback?")?;
    Some(
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(k, v)| (decode(k), decode(v)))
            .collect(),
    )
}

fn reply(mut stream: TcpStream, status: &str, text: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>OpenMusic</title>\
         <body style=\"font:16px system-ui;background:#000;color:#f5f5f7;display:grid;place-items:center;height:90vh\">{text}</body>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    // The browser tab only shows a courtesy message; login has already succeeded or failed.
    if let Err(e) = stream.write_all(response.as_bytes()) {
        eprintln!("openmusic: couldn't answer the browser after Spotify login: {e}");
    }
}

fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String, String> {
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("Can't wait for Spotify's answer: {e}"))?;
    let deadline = Instant::now() + LOGIN_WAIT;
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if Instant::now() > deadline {
                    return Err("Spotify login timed out. Try Connect Spotify again.".into());
                }
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(format!("Can't read Spotify's answer: {e}")),
        };
        stream
            .set_nonblocking(false)
            .map_err(|e| format!("Can't read Spotify's answer: {e}"))?;
        let mut line = String::new();
        BufReader::new(&stream)
            .read_line(&mut line)
            .map_err(|e| format!("Can't read Spotify's answer: {e}"))?;
        let Some(params) = callback_params(&line) else {
            reply(stream, "404 Not Found", "Not found");
            continue;
        };
        let get = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        if get("state").as_deref() != Some(state) {
            reply(stream, "400 Bad Request", "This login doesn't belong to OpenMusic.");
            return Err("Spotify's answer didn't match this login. Try again.".into());
        }
        if let Some(error) = get("error") {
            reply(stream, "200 OK", "Spotify wasn't connected. You can close this tab.");
            return Err(format!("Spotify login was cancelled ({error})"));
        }
        let Some(code) = get("code") else {
            reply(stream, "400 Bad Request", "Spotify sent no login code.");
            return Err("Spotify sent no login code".into());
        };
        reply(stream, "200 OK", "Spotify is connected. You can close this tab and go back to OpenMusic.");
        return Ok(code);
    }
}

fn spotify_error(status: u16, body: &str, what: &str) -> String {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let reason = parsed["error"]["reason"].as_str().unwrap_or_default();
    let message = parsed["error"]["message"]
        .as_str()
        .or_else(|| parsed["error_description"].as_str())
        .unwrap_or(body)
        .chars()
        .take(200)
        .collect::<String>();
    if parsed["error"].as_str() == Some("invalid_grant") {
        return "Your Spotify login expired. Click your profile and connect Spotify again.".into();
    }
    match (status, reason) {
        (_, "NO_ACTIVE_DEVICE") | (404, _) => "Spotify isn't ready to play. Check that the Spotify app is running and logged in.".into(),
        (_, "PREMIUM_REQUIRED") => "Spotify only allows this with Premium.".into(),
        (401, _) => "Your Spotify login expired. Click your profile and connect Spotify again.".into(),
        _ => format!("{what} failed: {message} ({status})"),
    }
}

impl Spotify {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let file = dir.join("spotify.json");
        let auth: Option<Auth> = store::load(&file)?;
        Ok(Self {
            file,
            auth: Mutex::new(auth),
            agent: links::agent(),
        })
    }

    /// The saved login is replaced as a whole, so a panic can't leave it half updated.
    fn lock(&self) -> MutexGuard<'_, Option<Auth>> {
        self.auth.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn connected(&self) -> bool {
        self.lock().is_some()
    }

    pub fn disconnect(&self) -> Result<(), String> {
        *self.lock() = None;
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("Can't remove the Spotify login: {e}")),
            _ => Ok(()),
        }
    }

    /// Opens Spotify's approval page and waits for the browser to come back with a code.
    pub fn connect(&self, client_id: &str, open_browser: impl FnOnce(&str) -> Result<(), String>) -> Result<(), String> {
        let client_id = client_id.trim();
        if client_id.len() != 32 || !client_id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("That isn't a Client ID. It's the 32-character code on your app's page in the Spotify dashboard.".into());
        }
        let verifier = random_text(64)?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = random_text(16)?;
        let listener = TcpListener::bind(LISTEN)
            .map_err(|e| format!("Can't listen on {LISTEN} for Spotify's answer: {e}"))?;
        let url = format!(
            "https://accounts.spotify.com/authorize?response_type=code&client_id={}&scope={}&redirect_uri={}&code_challenge_method=S256&code_challenge={challenge}&state={state}",
            encode(client_id),
            encode(SCOPES),
            encode(REDIRECT),
        );
        open_browser(&url)?;
        let code = wait_for_code(&listener, &state)?;
        let token = self.token_request(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", REDIRECT),
            ("client_id", client_id),
            ("code_verifier", &verifier),
        ])?;
        let auth = Auth {
            client_id: client_id.to_string(),
            access_token: token.access_token,
            refresh_token: token
                .refresh_token
                .ok_or_else(|| "Spotify didn't send a refresh token".to_string())?,
            expires_at: now() + token.expires_in,
        };
        store::save(&self.file, &auth)?;
        *self.lock() = Some(auth);
        Ok(())
    }

    fn token_request(&self, form: &[(&str, &str)]) -> Result<TokenResponse, String> {
        let mut response = self
            .agent
            .post("https://accounts.spotify.com/api/token")
            .send_form(form.iter().copied())
            .map_err(|e| format!("Can't reach Spotify: {e}"))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("Can't read Spotify's answer: {e}"))?;
        if !(200..300).contains(&status) {
            return Err(spotify_error(status, &body, "Spotify login"));
        }
        serde_json::from_str(&body).map_err(|e| format!("Unexpected answer from Spotify: {e}"))
    }

    /// Refreshes while holding the lock, so two calls can't spend the same refresh token.
    fn token(&self) -> Result<String, String> {
        let mut saved = self.lock();
        let auth = saved
            .as_ref()
            .ok_or_else(|| "Connect Spotify first: click your profile, then Connect Spotify.".to_string())?;
        if auth.expires_at > now() + 60 {
            return Ok(auth.access_token.clone());
        }
        let fresh = self.token_request(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &auth.refresh_token),
            ("client_id", &auth.client_id),
        ])?;
        let renewed = Auth {
            client_id: auth.client_id.clone(),
            access_token: fresh.access_token,
            refresh_token: fresh.refresh_token.unwrap_or_else(|| auth.refresh_token.clone()),
            expires_at: now() + fresh.expires_in,
        };
        store::save(&self.file, &renewed)?;
        let token = renewed.access_token.clone();
        *saved = Some(renewed);
        Ok(token)
    }

    fn api(&self, method: Method, path: &str, body: Option<Value>) -> Result<(u16, String), String> {
        let bearer = format!("Bearer {}", self.token()?);
        let url = format!("{API}{path}");
        let sent = match method {
            Method::Get => self.agent.get(&url).header("Authorization", &bearer).call(),
            Method::Put => {
                let request = self.agent.put(&url).header("Authorization", &bearer);
                match body {
                    Some(b) => request.send_json(b),
                    None => request.send_empty(),
                }
            }
            Method::Post => {
                let request = self.agent.post(&url).header("Authorization", &bearer);
                match body {
                    Some(b) => request.send_json(b),
                    None => request.send_empty(),
                }
            }
        };
        let mut response = sent.map_err(|e| format!("Can't reach Spotify: {e}"))?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("Can't read Spotify's answer: {e}"))?;
        Ok((status, text))
    }

    fn expect_ok(&self, method: Method, path: &str, body: Option<Value>, what: &str) -> Result<(), String> {
        let (status, text) = self.api(method, path, body)?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(spotify_error(status, &text, what))
        }
    }

    /// Prefers a computer, so music plays on this PC rather than a phone.
    fn pick_device(&self) -> Result<Option<String>, String> {
        let (status, text) = self.api(Method::Get, "/me/player/devices", None)?;
        if !(200..300).contains(&status) {
            return Err(spotify_error(status, &text, "Finding your Spotify app"));
        }
        let parsed: Value = serde_json::from_str(&text).map_err(|e| format!("Unexpected answer from Spotify: {e}"))?;
        let devices = parsed["devices"].as_array().cloned().unwrap_or_default();
        Ok(devices
            .iter()
            .find(|d| d["type"].as_str() == Some("Computer"))
            .or_else(|| devices.first())
            .and_then(|d| d["id"].as_str())
            .map(str::to_string))
    }

    /// Starts the Spotify app when it isn't running and waits until it shows up as a player.
    fn wake_device(&self, launch: impl FnOnce() -> Result<(), String>) -> Result<String, String> {
        if let Some(device) = self.pick_device()? {
            return Ok(device);
        }
        launch()?;
        let deadline = Instant::now() + LAUNCH_WAIT;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if let Some(device) = self.pick_device()? {
                return Ok(device);
            }
            if Instant::now() > deadline {
                return Err("Spotify didn't start in time. Check that you're logged in to the Spotify app, then try again.".into());
            }
        }
    }

    /// Plays `ids[index]` and queues the songs after it, up to Spotify's comfortable request size.
    pub fn play(&self, ids: &[String], index: usize, launch: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let uris: Vec<String> = ids
            .iter()
            .skip(index)
            .take(QUEUE_LIMIT)
            .map(|id| format!("spotify:track:{id}"))
            .collect();
        if uris.is_empty() {
            return Err("No Spotify song to play".into());
        }
        let body = json!({ "uris": uris });
        let (status, text) = self.api(Method::Put, "/me/player/play", Some(body.clone()))?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if status != 404 {
            return Err(spotify_error(status, &text, "Playing on Spotify"));
        }
        // Nothing is active yet: wake the Spotify app on this PC and play there. A freshly
        // started app can refuse the first command, so it gets a few tries.
        let device = self.wake_device(launch)?;
        let path = format!("/me/player/play?device_id={}", encode(&device));
        let mut tries = 0;
        loop {
            let (status, text) = self.api(Method::Put, &path, Some(body.clone()))?;
            if (200..300).contains(&status) {
                return Ok(());
            }
            tries += 1;
            if status != 404 || tries == 4 {
                return Err(spotify_error(status, &text, "Playing on Spotify"));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    pub fn control(&self, action: Action) -> Result<(), String> {
        let (method, path) = match action {
            Action::Pause => (Method::Put, "/me/player/pause"),
            Action::Resume => (Method::Put, "/me/player/play"),
            Action::Next => (Method::Post, "/me/player/next"),
            Action::Previous => (Method::Post, "/me/player/previous"),
        };
        self.expect_ok(method, path, None, "Spotify")
    }

    pub fn seek(&self, seconds: f64) -> Result<(), String> {
        let ms = (seconds.max(0.0) * 1000.0).round() as u64;
        self.expect_ok(Method::Put, &format!("/me/player/seek?position_ms={ms}"), None, "Jumping in the song")
    }

    pub fn volume(&self, volume: f32) -> Result<(), String> {
        let percent = (volume.clamp(0.0, 1.0) * 100.0).round() as u32;
        self.expect_ok(Method::Put, &format!("/me/player/volume?volume_percent={percent}"), None, "Changing Spotify's volume")
    }

    /// Development mode apps get at most 10 results per search.
    pub fn search(&self, text: &str) -> Result<Vec<Found>, String> {
        let (status, body) = self.api(Method::Get, &format!("/search?type=track&limit=10&q={}", encode(text.trim())), None)?;
        if !(200..300).contains(&status) {
            return Err(spotify_error(status, &body, "Searching Spotify"));
        }
        let v: Value = serde_json::from_str(&body).map_err(|e| format!("Unexpected answer from Spotify: {e}"))?;
        Ok(v["tracks"]["items"].as_array().map(|items| items.iter().filter_map(found_from).collect()).unwrap_or_default())
    }

    pub fn state(&self) -> Result<Option<Playback>, String> {
        let (status, text) = self.api(Method::Get, "/me/player", None)?;
        if status == 204 || text.trim().is_empty() {
            return Ok(None);
        }
        if !(200..300).contains(&status) {
            return Err(spotify_error(status, &text, "Reading Spotify"));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("Unexpected answer from Spotify: {e}"))?;
        Ok(playback_from(&v))
    }
}

fn artists_of(item: &Value) -> String {
    item["artists"]
        .as_array()
        .map(|list| list.iter().filter_map(|a| a["name"].as_str()).collect::<Vec<_>>().join(", "))
        .unwrap_or_default()
}

fn found_from(item: &Value) -> Option<Found> {
    Some(Found {
        id: item["id"].as_str()?.to_string(),
        title: item["name"].as_str().unwrap_or_default().to_string(),
        artist: artists_of(item),
        album: item["album"]["name"].as_str().unwrap_or_default().to_string(),
        image: item["album"]["images"][0]["url"].as_str().map(str::to_string),
        duration: item["duration_ms"].as_f64().unwrap_or(0.0) / 1000.0,
    })
}

fn playback_from(v: &Value) -> Option<Playback> {
    let item = &v["item"];
    let id = item["id"].as_str()?;
    let artist = artists_of(item);
    Some(Playback {
        id: id.to_string(),
        title: item["name"].as_str().unwrap_or_default().to_string(),
        artist,
        image: item["album"]["images"][0]["url"].as_str().map(str::to_string),
        playing: v["is_playing"].as_bool().unwrap_or(false),
        position: v["progress_ms"].as_f64().unwrap_or(0.0) / 1000.0,
        duration: item["duration_ms"].as_f64().unwrap_or(0.0) / 1000.0,
        volume: v["device"]["volume_percent"].as_u64(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_callback_query() {
        let params = callback_params("GET /callback?code=AQB%2Bx-y_z&state=abc123 HTTP/1.1\r\n").unwrap();
        assert_eq!(params, vec![("code".to_string(), "AQB+x-y_z".to_string()), ("state".to_string(), "abc123".to_string())]);
        assert!(callback_params("GET /favicon.ico HTTP/1.1").is_none());
    }

    #[test]
    fn encodes_like_a_form() {
        assert_eq!(encode("http://127.0.0.1:43821/callback"), "http%3A%2F%2F127.0.0.1%3A43821%2Fcallback");
        assert_eq!(encode("a b"), "a%20b");
        assert_eq!(decode("a%20b%2"), "a b%2");
    }

    #[test]
    fn verifier_uses_only_allowed_characters() {
        let v = random_text(64).unwrap();
        assert_eq!(v.len(), 64);
        assert!(v.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn pkce_challenge_matches_rfc_example() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn login_waits_for_the_callback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let browser = std::thread::spawn(move || {
            for path in ["/favicon.ico", "/callback?code=good%2Dcode&state=s1"] {
                let mut s = TcpStream::connect(addr).unwrap();
                s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
                let mut answer = String::new();
                std::io::Read::read_to_string(&mut s, &mut answer).unwrap();
                assert!(answer.starts_with("HTTP/1.1"));
            }
        });
        assert_eq!(wait_for_code(&listener, "s1").unwrap(), "good-code");
        browser.join().unwrap();
    }

    #[test]
    fn friendly_errors() {
        let body = r#"{"error":{"status":404,"message":"Player command failed: No active device found","reason":"NO_ACTIVE_DEVICE"}}"#;
        assert!(spotify_error(404, body, "x").contains("isn't ready to play"));
        let body = r#"{"error":{"status":403,"message":"Player command failed: Premium required","reason":"PREMIUM_REQUIRED"}}"#;
        assert!(spotify_error(403, body, "x").contains("Premium"));
    }

    #[test]
    fn reads_search_results() {
        let item = json!({ "id": "t1", "name": "Levels", "duration_ms": 199000,
            "artists": [{ "name": "Avicii" }], "album": { "name": "Levels", "images": [{ "url": "https://i.scdn.co/image/a" }] } });
        let f = found_from(&item).unwrap();
        assert_eq!((f.title.as_str(), f.artist.as_str(), f.duration), ("Levels", "Avicii", 199.0));
        assert_eq!(f.image.as_deref(), Some("https://i.scdn.co/image/a"));
    }

    #[test]
    fn reads_playback_state() {
        let v = json!({
            "is_playing": true,
            "progress_ms": 61500,
            "device": { "volume_percent": 40 },
            "item": { "id": "abc", "name": "Gyaru", "duration_ms": 180000,
                      "artists": [{ "name": "A" }, { "name": "B" }],
                      "album": { "images": [{ "url": "https://i.scdn.co/image/x" }] } }
        });
        let p = playback_from(&v).unwrap();
        assert_eq!((p.title.as_str(), p.artist.as_str(), p.playing), ("Gyaru", "A, B", true));
        assert_eq!(p.position, 61.5);
        assert_eq!(p.volume, Some(40));
        assert!(playback_from(&json!({ "is_playing": false, "item": null })).is_none());
    }
}

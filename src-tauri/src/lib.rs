mod effects;
mod library;
mod links;
mod lyrics;
mod media;
mod player;
mod spotify;
mod spotify_web;
mod store;
mod visual;

use player::{Cmd, PlayerHandle};
use spotify_web::Spotify;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use store::{Collection, Library, Look, MissingTrack, Playlist, Settings};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

pub struct AppState {
    dir: PathBuf,
    data: Mutex<Data>,
}

struct Data {
    library: Library,
    collection: Collection,
    settings: Settings,
}

impl AppState {
    fn load(dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(dir.join("covers"))
            .map_err(|e| format!("Can't create {}: {e}", dir.display()))?;
        let data = Data {
            library: store::load(&dir.join("library.json"))?,
            collection: store::load(&dir.join("collection.json"))?,
            settings: store::load(&dir.join("settings.json"))?,
        };
        Ok(Self {
            dir,
            data: Mutex::new(data),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Data>, String> {
        self.data
            .lock()
            .map_err(|_| "OpenMusic hit an earlier error; restart it".to_string())
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn covers(&self) -> PathBuf {
        self.dir.join("covers")
    }

    /// Runs a change on the playlists and likes, saves them, and returns the new state.
    fn edit(&self, change: impl FnOnce(&mut Collection) -> Result<(), String>) -> Result<Collection, String> {
        let mut data = self.lock()?;
        change(&mut data.collection)?;
        store::save(&self.file("collection.json"), &data.collection)?;
        Ok(data.collection.clone())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    library: Library,
    collection: Collection,
    settings: Settings,
    initial: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanSummary {
    added: usize,
    failed: Vec<String>,
    library: Library,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportSummary {
    playlists: usize,
    matched: usize,
    missing: usize,
    collection: Collection,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PasteSummary {
    playable: usize,
    spotify_only: usize,
    failed: Vec<String>,
    collection: Collection,
}

fn user_initial() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .and_then(|name| name.chars().find(|c| c.is_alphanumeric()))
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into())
}

fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    format!("p{millis}-{}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

fn clean_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A playlist needs a name".into());
    }
    Ok(name.chars().take(80).collect())
}

fn find_playlist<'a>(c: &'a mut Collection, id: &str) -> Result<&'a mut Playlist, String> {
    c.playlists
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| "That playlist doesn't exist anymore".to_string())
}

#[tauri::command]
fn get_state(state: State<'_, AppState>) -> Result<Snapshot, String> {
    let data = state.lock()?;
    Ok(Snapshot {
        library: data.library.clone(),
        collection: data.collection.clone(),
        settings: data.settings.clone(),
        initial: user_initial(),
    })
}

#[tauri::command]
async fn add_folder(app: AppHandle) -> Result<Option<ScanSummary>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = app
            .dialog()
            .file()
            .set_title("Choose a folder with music")
            .blocking_pick_folder()
        else {
            return Ok(None);
        };
        let folder = picked.into_path().map_err(|e| e.to_string())?;
        let state = app.state::<AppState>();
        let scan = library::scan(&folder, &state.covers());
        let mut data = state.lock()?;
        let folder = folder.to_string_lossy().into_owned();
        if !data.library.folders.contains(&folder) {
            data.library.folders.push(folder);
        }
        let added = library::merge(&mut data.library.tracks, scan.tracks);
        let edits = data.library.edits.clone();
        library::apply_edits(&mut data.library.tracks, &edits);
        store::save(&state.file("library.json"), &data.library)?;
        Ok(Some(ScanSummary {
            added,
            failed: scan.failed,
            library: data.library.clone(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Scans every saved folder again, picking up new files and dropping deleted ones.
#[tauri::command]
async fn rescan(app: AppHandle) -> Result<ScanSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (folders, files) = {
            let data = state.lock()?;
            (data.library.folders.clone(), data.library.files.clone())
        };
        let mut tracks = Vec::new();
        let mut failed = Vec::new();
        for file in &files {
            match library::read_track(Path::new(file), &state.covers()) {
                Ok(track) => tracks.push(track),
                Err(e) => failed.push(format!("{file}: {e}")),
            }
        }
        for folder in &folders {
            let path = Path::new(folder);
            if !path.is_dir() {
                failed.push(format!("{folder}: folder not found"));
                continue;
            }
            let scan = library::scan(path, &state.covers());
            tracks.extend(scan.tracks);
            failed.extend(scan.failed);
        }
        let mut data = state.lock()?;
        let before: std::collections::HashSet<String> =
            data.library.tracks.iter().map(|t| t.id.clone()).collect();
        let added = tracks.iter().filter(|t| !before.contains(&t.id)).count();
        tracks.dedup_by(|a, b| a.id == b.id);
        library::sort(&mut tracks);
        library::apply_edits(&mut tracks, &data.library.edits);
        data.library.tracks = tracks;
        store::save(&state.file("library.json"), &data.library)?;
        Ok(ScanSummary {
            added,
            failed,
            library: data.library.clone(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Adds single music files, for songs that aren't in a folder you want to add whole.
#[tauri::command]
async fn add_files(app: AppHandle) -> Result<Option<ScanSummary>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = app
            .dialog()
            .file()
            .set_title("Choose songs")
            .add_filter("Music", library::EXTENSIONS)
            .blocking_pick_files()
        else {
            return Ok(None);
        };
        let state = app.state::<AppState>();
        let mut found = Vec::new();
        let mut failed = Vec::new();
        let mut paths = Vec::new();
        for file in picked {
            let path = file.into_path().map_err(|e| e.to_string())?;
            match library::read_track(&path, &state.covers()) {
                Ok(track) => {
                    paths.push(path.to_string_lossy().into_owned());
                    found.push(track);
                }
                Err(e) => failed.push(format!("{}: {e}", path.display())),
            }
        }
        let mut data = state.lock()?;
        for path in paths {
            if !data.library.files.contains(&path) {
                data.library.files.push(path);
            }
        }
        let added = library::merge(&mut data.library.tracks, found);
        let edits = data.library.edits.clone();
        library::apply_edits(&mut data.library.tracks, &edits);
        store::save(&state.file("library.json"), &data.library)?;
        Ok(Some(ScanSummary {
            added,
            failed,
            library: data.library.clone(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn change_edit(state: &AppState, id: &str, change: impl FnOnce(&mut store::Edit)) -> Result<Library, String> {
    let mut data = state.lock()?;
    if !data.library.tracks.iter().any(|t| t.id == id) {
        return Err("That song isn't in your library anymore".into());
    }
    change(data.library.edits.entry(id.to_string()).or_default());
    let edits = data.library.edits.clone();
    library::apply_edits(&mut data.library.tracks, &edits);
    store::save(&state.file("library.json"), &data.library)?;
    Ok(data.library.clone())
}

#[tauri::command]
fn edit_song(id: String, title: String, artist: String, state: State<'_, AppState>) -> Result<Library, String> {
    let title = title.trim().chars().take(200).collect::<String>();
    let artist = artist.trim().chars().take(200).collect::<String>();
    if title.is_empty() {
        return Err("A song needs a title".into());
    }
    change_edit(&state, &id, |edit| {
        edit.title = Some(title);
        edit.artist = Some(artist);
    })
}

/// Lets you pick a picture for a song. None when the picker is closed.
#[tauri::command]
async fn set_song_cover(app: AppHandle, id: String) -> Result<Option<Library>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = app
            .dialog()
            .file()
            .set_title("Choose a picture")
            .add_filter("Pictures", &["jpg", "jpeg", "png", "webp"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let path = picked.into_path().map_err(|e| e.to_string())?;
        let bytes = fs::read(&path).map_err(|e| format!("Can't read {}: {e}", path.display()))?;
        let state = app.state::<AppState>();
        let (cover, color) = library::save_cover(&bytes, &state.covers())?;
        change_edit(&state, &id, |edit| {
            edit.cover = Some(cover);
            edit.color = color;
        })
        .map(Some)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Forgets your changes and reads the song's info from the file again.
#[tauri::command]
fn reset_song(id: String, state: State<'_, AppState>) -> Result<Library, String> {
    let mut data = state.lock()?;
    data.library.edits.remove(&id);
    let covers = state.covers();
    let track = data
        .library
        .tracks
        .iter_mut()
        .find(|t| t.id == id)
        .ok_or_else(|| "That song isn't in your library anymore".to_string())?;
    *track = library::read_track(Path::new(&track.path), &covers)?;
    store::save(&state.file("library.json"), &data.library)?;
    Ok(data.library.clone())
}

/// `save` is false while a slider moves, so the disk is written once at the end.
#[tauri::command]
fn set_effects(effects: effects::Effects, save: bool, state: State<'_, AppState>, player: State<'_, PlayerHandle>) -> Result<(), String> {
    player.send(Cmd::Effects(effects.clone()))?;
    if save {
        let mut data = state.lock()?;
        data.settings.effects = effects;
        store::save(&state.file("settings.json"), &data.settings)?;
    }
    Ok(())
}

#[tauri::command]
fn play(id: String, state: State<'_, AppState>, player: State<'_, PlayerHandle>) -> Result<Collection, String> {
    let (path, duration) = {
        let data = state.lock()?;
        let track = data
            .library
            .tracks
            .iter()
            .find(|t| t.id == id)
            .ok_or_else(|| "That song isn't in your library anymore".to_string())?;
        (track.path.clone(), track.duration)
    };
    player.send(Cmd::Load {
        id: id.clone(),
        path,
        duration,
    })?;
    state.edit(|c| {
        c.recent.retain(|r| r != &id);
        c.recent.insert(0, id);
        c.recent.truncate(30);
        Ok(())
    })
}

#[tauri::command]
fn toggle(player: State<'_, PlayerHandle>) -> Result<(), String> {
    player.send(Cmd::Toggle)
}

#[tauri::command]
fn seek(seconds: f64, player: State<'_, PlayerHandle>) -> Result<(), String> {
    player.send(Cmd::Seek(seconds))
}

/// `save` is false while the slider is being dragged, so the disk is only written once.
#[tauri::command]
fn set_volume(volume: f32, save: bool, state: State<'_, AppState>, player: State<'_, PlayerHandle>) -> Result<(), String> {
    player.send(Cmd::Volume(volume))?;
    if save {
        let mut data = state.lock()?;
        data.settings.volume = volume.clamp(0.0, 1.0);
        store::save(&state.file("settings.json"), &data.settings)?;
    }
    Ok(())
}

#[tauri::command]
fn set_theme(theme: String, state: State<'_, AppState>) -> Result<(), String> {
    if theme != "dark" && theme != "light" {
        return Err(format!("Unknown theme {theme}"));
    }
    let mut data = state.lock()?;
    data.settings.theme = theme;
    store::save(&state.file("settings.json"), &data.settings)
}

#[tauri::command]
fn set_look(look: Look, state: State<'_, AppState>) -> Result<(), String> {
    let mut data = state.lock()?;
    data.settings.look = look;
    store::save(&state.file("settings.json"), &data.settings)
}

#[tauri::command]
async fn lyrics(title: String, artist: String, duration: f64) -> Result<Option<lyrics::Lyrics>, String> {
    tauri::async_runtime::spawn_blocking(move || lyrics::find(&title, &artist, duration))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn media_update(app: AppHandle, now: Option<media::NowPlaying>) -> Result<(), String> {
    media::update(&app, now)
}

#[tauri::command]
fn set_liked(id: String, liked: bool, state: State<'_, AppState>) -> Result<Collection, String> {
    state.edit(|c| {
        c.liked.retain(|l| l != &id);
        if liked {
            c.liked.insert(0, id);
        }
        Ok(())
    })
}

#[tauri::command]
fn create_playlist(name: String, state: State<'_, AppState>) -> Result<Collection, String> {
    let name = clean_name(&name)?;
    state.edit(|c| {
        c.playlists.push(Playlist {
            id: new_id(),
            name,
            tracks: Vec::new(),
            missing: Vec::new(),
            pinned: false,
        });
        Ok(())
    })
}

#[tauri::command]
fn rename_playlist(id: String, name: String, state: State<'_, AppState>) -> Result<Collection, String> {
    let name = clean_name(&name)?;
    state.edit(|c| {
        find_playlist(c, &id)?.name = name;
        Ok(())
    })
}

#[tauri::command]
fn delete_playlist(id: String, state: State<'_, AppState>) -> Result<Collection, String> {
    state.edit(|c| {
        let before = c.playlists.len();
        c.playlists.retain(|p| p.id != id);
        if c.playlists.len() == before {
            return Err("That playlist doesn't exist anymore".into());
        }
        Ok(())
    })
}

#[tauri::command]
fn set_pinned(id: String, pinned: bool, state: State<'_, AppState>) -> Result<Collection, String> {
    state.edit(|c| {
        find_playlist(c, &id)?.pinned = pinned;
        Ok(())
    })
}

#[tauri::command]
fn add_to_playlist(id: String, track_id: String, state: State<'_, AppState>) -> Result<Collection, String> {
    state.edit(|c| {
        let playlist = find_playlist(c, &id)?;
        if !playlist.tracks.contains(&track_id) {
            playlist.tracks.push(track_id);
        }
        Ok(())
    })
}

#[tauri::command]
fn remove_from_playlist(id: String, track_id: String, state: State<'_, AppState>) -> Result<Collection, String> {
    state.edit(|c| {
        find_playlist(c, &id)?.tracks.retain(|t| t != &track_id);
        Ok(())
    })
}

#[tauri::command]
async fn import_spotify(app: AppHandle) -> Result<Option<ImportSummary>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(files) = app
            .dialog()
            .file()
            .set_title("Pick Playlist1.json and YourLibrary.json from your Spotify download")
            .add_filter("Spotify data", &["json"])
            .blocking_pick_files()
        else {
            return Ok(None);
        };
        let mut export = spotify::Export::default();
        for file in files {
            let path = file.into_path().map_err(|e| e.to_string())?;
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("Can't read {}: {e}", path.display()))?;
            let value: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| format!("{name} isn't a Spotify data file: {e}"))?;
            export.absorb(&value, &name);
        }
        if export.is_empty() {
            return Err("No playlists or saved songs in those files. Pick Playlist1.json or YourLibrary.json from the Spotify download.".into());
        }

        let state = app.state::<AppState>();
        let tracks = state.lock()?.library.tracks.clone();
        let matcher = spotify::Matcher::new(&tracks);
        let (mut matched, mut missing) = (0, 0);
        let playlists = export.playlists.len();
        let collection = state.edit(|c| {
            for list in export.playlists {
                let (found, lost) = matcher.resolve(&list.songs);
                matched += found.len();
                missing += lost.len();
                c.playlists.push(Playlist {
                    id: new_id(),
                    name: list.name,
                    tracks: found,
                    missing: lost,
                    pinned: false,
                });
            }
            let (found, lost) = matcher.resolve(&export.liked);
            matched += found.len();
            missing += lost.len();
            for id in found {
                if !c.liked.contains(&id) {
                    c.liked.push(id);
                }
            }
            for song in lost {
                if !c.liked_missing.contains(&song) {
                    c.liked_missing.push(song);
                }
            }
            Ok(())
        })?;
        Ok(Some(ImportSummary {
            playlists,
            matched,
            missing,
            collection,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Makes a playlist from pasted Spotify song links. Songs that are also in your music
/// folders become playable; the rest keep Spotify's title and cover.
#[tauri::command]
async fn import_spotify_links(app: AppHandle, name: String, text: String) -> Result<PasteSummary, String> {
    let name = clean_name(&name)?;
    let ids = links::track_ids(&text);
    if ids.is_empty() {
        return Err(if text.contains("/playlist/") || text.contains("/album/") {
            "That's a link to a whole playlist. Open it in Spotify, click a song, press Ctrl+A, then Ctrl+C, and paste here.".into()
        } else {
            "No Spotify song links found. In Spotify, select songs, press Ctrl+C, and paste here.".into()
        });
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let fetched = links::fetch(&ids, &state.covers());
        let tracks = state.lock()?.library.tracks.clone();
        let matcher = spotify::Matcher::new(&tracks);
        let mut playable = Vec::new();
        let mut spotify_only = Vec::new();
        let mut failed = Vec::new();
        for result in fetched {
            match result {
                Ok(song) => {
                    let wanted = spotify::Song {
                        title: song.title.clone(),
                        ..spotify::Song::default()
                    };
                    match matcher.find(&wanted) {
                        Some(id) if !playable.contains(&id) => playable.push(id),
                        Some(_) => {}
                        None => spotify_only.push(MissingTrack {
                            title: song.title,
                            artist: String::new(),
                            cover: song.cover,
                            color: song.color,
                            spotify: Some(song.id),
                        }),
                    }
                }
                Err(e) => failed.push(e),
            }
        }
        if playable.is_empty() && spotify_only.is_empty() {
            return Err(failed
                .first()
                .cloned()
                .unwrap_or_else(|| "Spotify didn't return any songs".into()));
        }
        let summary = (playable.len(), spotify_only.len());
        let collection = state.edit(|c| {
            c.playlists.push(Playlist {
                id: new_id(),
                name,
                tracks: playable,
                missing: spotify_only,
                pinned: false,
            });
            Ok(())
        })?;
        Ok(PasteSummary {
            playable: summary.0,
            spotify_only: summary.1,
            failed,
            collection,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Spotify calls go over the network, so they run off the main thread.
async fn with_spotify<T: Send + 'static>(
    app: AppHandle,
    job: impl FnOnce(&Spotify) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || job(&app.state::<Spotify>()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn spotify_status(spotify: State<'_, Spotify>) -> bool {
    spotify.connected()
}

#[tauri::command]
fn spotify_open_dashboard(app: AppHandle) -> Result<(), String> {
    app.opener()
        .open_url("https://developer.spotify.com/dashboard", None::<&str>)
        .map_err(|e| format!("Can't open the browser: {e}"))
}

#[tauri::command]
async fn spotify_connect(app: AppHandle, client_id: String) -> Result<(), String> {
    let opener = app.clone();
    with_spotify(app, move |s| {
        s.connect(&client_id, |url| {
            opener
                .opener()
                .open_url(url, None::<&str>)
                .map_err(|e| format!("Can't open the browser: {e}"))
        })
    })
    .await
}

#[tauri::command]
fn spotify_disconnect(spotify: State<'_, Spotify>) -> Result<(), String> {
    spotify.disconnect()
}

/// Starts the Spotify app minimized. The installer puts it in AppData; the Microsoft Store
/// version is reached through its app alias, or failing both, through the spotify: link.
fn launch_spotify(app: &AppHandle) -> Result<(), String> {
    let candidates = [("APPDATA", "Spotify\\Spotify.exe"), ("LOCALAPPDATA", "Microsoft\\WindowsApps\\Spotify.exe")];
    for (var, rest) in candidates {
        let Ok(base) = std::env::var(var) else { continue };
        let exe = Path::new(&base).join(rest);
        if exe.exists() {
            return std::process::Command::new(&exe)
                .arg("--minimized")
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("Can't start Spotify: {e}"));
        }
    }
    app.opener()
        .open_url("spotify:", None::<&str>)
        .map_err(|e| format!("Can't start Spotify. Is it installed? ({e})"))
}

#[tauri::command]
async fn spotify_play(app: AppHandle, ids: Vec<String>, index: usize) -> Result<(), String> {
    let launcher = app.clone();
    with_spotify(app, move |s| s.play(&ids, index, || launch_spotify(&launcher))).await
}

#[tauri::command]
async fn spotify_control(app: AppHandle, action: String) -> Result<(), String> {
    let action = match action.as_str() {
        "pause" => spotify_web::Action::Pause,
        "resume" => spotify_web::Action::Resume,
        "next" => spotify_web::Action::Next,
        "previous" => spotify_web::Action::Previous,
        other => return Err(format!("Unknown Spotify action {other}")),
    };
    with_spotify(app, move |s| s.control(action)).await
}

#[tauri::command]
async fn spotify_seek(app: AppHandle, seconds: f64) -> Result<(), String> {
    with_spotify(app, move |s| s.seek(seconds)).await
}

#[tauri::command]
async fn spotify_volume(app: AppHandle, volume: f32) -> Result<(), String> {
    with_spotify(app, move |s| s.volume(volume)).await
}

#[tauri::command]
async fn spotify_search(app: AppHandle, text: String) -> Result<Vec<spotify_web::Found>, String> {
    with_spotify(app, move |s| s.search(&text)).await
}

/// `target` is a playlist id or "liked".
fn songs_of<'a>(c: &'a mut Collection, target: &str) -> Result<&'a mut Vec<MissingTrack>, String> {
    if target == "liked" {
        Ok(&mut c.liked_missing)
    } else {
        Ok(&mut find_playlist(c, target)?.missing)
    }
}

/// Saves a Spotify song into a playlist or the liked songs. A song OpenMusic already knows
/// brings its saved cover; a song from search brings Spotify's image, which is downloaded.
#[tauri::command]
async fn save_spotify_song(
    app: AppHandle,
    song: spotify_web::Found,
    target: String,
    cover: Option<String>,
    color: Option<String>,
) -> Result<Collection, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (cover, color) = match (&cover, &song.image) {
            (Some(_), _) => (cover, color),
            (None, Some(url)) => {
                let (file, color) = links::download_cover(&links::agent(), url, &state.covers(), &song.title)?;
                (Some(file), color)
            }
            (None, None) => (None, color),
        };
        state.edit(|c| {
            let list = songs_of(c, &target)?;
            if !list.iter().any(|m| m.spotify.as_deref() == Some(song.id.as_str())) {
                let entry = MissingTrack {
                    title: song.title,
                    artist: song.artist,
                    cover,
                    color,
                    spotify: Some(song.id),
                };
                if target == "liked" {
                    list.insert(0, entry);
                } else {
                    list.push(entry);
                }
            }
            Ok(())
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn remove_spotify_song(spotify: String, target: String, state: State<'_, AppState>) -> Result<Collection, String> {
    state.edit(|c| {
        songs_of(c, &target)?.retain(|m| m.spotify.as_deref() != Some(spotify.as_str()));
        Ok(())
    })
}

#[tauri::command]
async fn spotify_state(app: AppHandle) -> Result<Option<spotify_web::Playback>, String> {
    with_spotify(app, |s| s.state()).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let state = AppState::load(dir.clone())?;
            let (volume, effects) = {
                let data = state.lock()?;
                (data.settings.volume, data.settings.effects.clone())
            };
            app.manage(Spotify::load(&dir)?);
            app.manage(state);
            let tap = player::SharedTap::default();
            app.manage(PlayerHandle::spawn(app.handle().clone(), volume, tap.clone(), effects)?);
            visual::spawn(app.handle().clone(), tap)?;
            media::start(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            add_folder,
            rescan,
            play,
            toggle,
            seek,
            set_volume,
            set_theme,
            set_liked,
            create_playlist,
            rename_playlist,
            delete_playlist,
            set_pinned,
            add_to_playlist,
            remove_from_playlist,
            import_spotify,
            import_spotify_links,
            spotify_status,
            spotify_open_dashboard,
            spotify_connect,
            spotify_disconnect,
            spotify_play,
            spotify_control,
            spotify_seek,
            spotify_volume,
            spotify_state,
            spotify_search,
            save_spotify_song,
            remove_spotify_song,
            set_look,
            lyrics,
            media_update,
            add_files,
            edit_song,
            set_song_cover,
            reset_song,
            set_effects,
        ])
        .run(tauri::generate_context!())
        .expect("OpenMusic failed to start");
}

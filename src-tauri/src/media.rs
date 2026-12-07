//! Media keys and the Windows media popup (next to the volume) for songs from your folders.
//! Spotify songs already show there through the Spotify app, so OpenMusic steps aside for them.
//! The controls belong to the main window's thread, so they live there and are only touched there.

use serde::{Deserialize, Serialize};
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use std::cell::RefCell;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

thread_local! {
    static CONTROLS: RefCell<Option<MediaControls>> = const { RefCell::new(None) };
}

#[derive(Serialize, Clone)]
struct Key {
    action: &'static str,
    position: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlaying {
    title: String,
    artist: String,
    cover: Option<String>,
    duration: f64,
    playing: bool,
    position: f64,
}

fn window_handle(app: &AppHandle) -> Option<*mut std::ffi::c_void> {
    #[cfg(windows)]
    {
        let window = app.get_webview_window("main")?;
        window.hwnd().ok().map(|h| h.0 as *mut std::ffi::c_void)
    }
    #[cfg(not(windows))]
    {
        let _ = app.get_webview_window("main");
        None
    }
}

/// Call on the main thread, once the window exists.
pub fn start(app: &AppHandle) {
    let config = PlatformConfig {
        display_name: "OpenMusic",
        dbus_name: "openmusic",
        hwnd: window_handle(app),
    };
    if cfg!(windows) && config.hwnd.is_none() {
        eprintln!("openmusic: no window handle, so media keys are off");
        return;
    }
    let mut controls = match MediaControls::new(config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("openmusic: media keys are off: {e:?}");
            return;
        }
    };
    let events = app.clone();
    let attached = controls.attach(move |event| {
        let key = match event {
            MediaControlEvent::Play => Key { action: "play", position: None },
            MediaControlEvent::Pause => Key { action: "pause", position: None },
            MediaControlEvent::Toggle => Key { action: "toggle", position: None },
            MediaControlEvent::Next => Key { action: "next", position: None },
            MediaControlEvent::Previous => Key { action: "previous", position: None },
            MediaControlEvent::SetPosition(MediaPosition(at)) => Key { action: "seek", position: Some(at.as_secs_f64()) },
            _ => return,
        };
        if let Err(e) = events.emit("media-key", key) {
            eprintln!("openmusic: failed to send a media key to the window: {e}");
        }
    });
    if let Err(e) = attached {
        eprintln!("openmusic: media keys are off: {e:?}");
        return;
    }
    CONTROLS.with(|c| *c.borrow_mut() = Some(controls));
}

/// Shows the song in the system media popup, or clears it when `now` is None.
pub fn update(app: &AppHandle, now: Option<NowPlaying>) -> Result<(), String> {
    app.run_on_main_thread(move || {
        CONTROLS.with(|cell| {
            let mut cell = cell.borrow_mut();
            let Some(controls) = cell.as_mut() else { return };
            let result = match &now {
                None => controls.set_playback(MediaPlayback::Stopped),
                Some(song) => {
                    let cover = song.cover.as_ref().map(|path| format!("file://{path}"));
                    let progress = Some(MediaPosition(Duration::from_secs_f64(song.position.max(0.0))));
                    controls
                        .set_metadata(MediaMetadata {
                            title: Some(&song.title),
                            artist: Some(&song.artist),
                            album: None,
                            cover_url: cover.as_deref(),
                            duration: Some(Duration::from_secs_f64(song.duration.max(0.0))),
                        })
                        .and_then(|_| {
                            controls.set_playback(if song.playing {
                                MediaPlayback::Playing { progress }
                            } else {
                                MediaPlayback::Paused { progress }
                            })
                        })
                }
            };
            if let Err(e) = result {
                eprintln!("openmusic: the media popup stopped working, so media keys are off: {e:?}");
                *cell = None;
            }
        })
    })
    .map_err(|e| format!("Can't update the media popup: {e}"))
}

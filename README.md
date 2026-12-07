# OpenMusic

A music player for Windows that plays your own music files and your Spotify songs, with synced 3D lyrics and visuals that move with the music. Written in Rust with Tauri 2 and a plain HTML, CSS and JavaScript front end.

![Playing a song](docs/playing.png)

| Lyrics | Full screen |
| --- | --- |
| ![Synced lyrics in full screen](docs/lyrics.png) | ![Full screen with rings](docs/fullscreen.png) |
| **Up next** | **Equalizer** |
| ![Up next panel](docs/upnext.png) | ![Equalizer](docs/equalizer.png) |

## Download

Get the setup file from the [Releases page](https://github.com/max42482/OpenMusic/releases/latest), run it, and OpenMusic is installed. Windows 10 and 11 already have everything it needs.

## Features

- **Your music:** add folders or single files (mp3, flac, m4a, ogg, wav). Title, artist, album, length and cover art come from the files. You can give any song your own title, artist and picture; your files are never changed.
- **Spotify:** paste song links copied from Spotify, import your Spotify data download, or search Spotify inside OpenMusic. Spotify songs play through the Spotify app, which needs Spotify Premium. See [Connect Spotify](#connect-spotify).
- **Playlists and likes:** create, rename, pin and delete playlists. Like songs with the heart, or double click the big cover.
- **Up next:** see what plays next, drag to reorder, remove songs, and add any song with Play next or Add to Up next. Spotify songs and your own files mix in one queue.
- **Lyrics:** synced lyrics from [LRCLIB](https://lrclib.net). The line playing now lights up word by word while the lines roll past in 3D. Click a line to jump there, and nudge the timing if a song is off.
- **Visuals:** a light in the song's colors rises behind the bottom bar, follows the spectrum and flashes on every beat. On Windows it listens to the speakers, so Spotify songs move it too.
- **Full screen player:** big cover or lyrics, with glow, bars or rings around the cover. Controls hide when the mouse stops.
- **Equalizer:** 10 bands, presets (Bass boost, Vocals, Slowed + reverb, Sped up and more), speed and reverb. It works on your own files; Spotify songs can't be changed by other apps.
- **Media keys** and the Windows media popup for your own files.
- **Customize:** color, dark or light, background blur, visuals, animations and a compact bar.

## Connect Spotify

Spotify only lets an app control playback with its own Client ID, and each Client ID works for at most 5 people. So everyone makes their own, once:

1. Go to the [Spotify developer dashboard](https://developer.spotify.com/dashboard), log in and click Create app.
2. Give it any name and description. Under Redirect URIs add exactly `http://127.0.0.1:43821/callback`. Tick Web API, accept the terms and save.
3. Open the app's settings and copy the Client ID.
4. In OpenMusic, click your profile letter (bottom left), then Connect Spotify, paste the Client ID and approve in the browser tab that opens.

Keep the Spotify app installed and logged in. OpenMusic starts it in the background when you play a Spotify song.

## Build it yourself

You need Rust (https://rustup.rs). On Windows you also need the Microsoft C++ Build Tools. On Linux: `sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev librsvg2-dev libasound2-dev`.

```
cd src-tauri
cargo run --release
```

On Windows you can also double click `Start OpenMusic.cmd`, which runs the same command.

To build the installer:

```
cargo install tauri-cli --version "^2" --locked
cargo tauri build
```

Run `cargo tauri build` from the project folder. The installer lands in `src-tauri/target/release/bundle`. To publish a new version, raise `version` in `src-tauri/tauri.conf.json`, then on GitHub open Actions, pick Release and click Run workflow. It builds the installer and puts it on the Releases page.

Tests: `cargo test` in `src-tauri`.

## Where things are

- `src-tauri/src/lib.rs`: commands the window calls, app state
- `src-tauri/src/player.rs`: playback thread
- `src-tauri/src/effects.rs`: equalizer, reverb and speed
- `src-tauri/src/visual.rs`: spectrum and beat detection for the visuals
- `src-tauri/src/library.rs`: folder scanning, tags, cover art and cover colors
- `src-tauri/src/spotify.rs`: reading the Spotify data download and matching songs
- `src-tauri/src/links.rs`: pasted Spotify links, titles and covers
- `src-tauri/src/spotify_web.rs`: Spotify login, search and playback control
- `src-tauri/src/lyrics.rs`: finding synced lyrics
- `src-tauri/src/media.rs`: media keys and the system media popup
- `src-tauri/src/store.rs`: saving to JSON files
- `ui/`: the window (`index.html`, `style.css`, `app.js`, `icons.js`)

Your library, playlists and settings are saved as JSON in the app data folder (`%APPDATA%\app.openmusic.player` on Windows).

## Credits

Icons are partly from [Lucide](https://lucide.dev) (ISC license). Lyrics come from [LRCLIB](https://lrclib.net). OpenMusic isn't made by or connected to Spotify.

## License

[MIT](LICENSE)

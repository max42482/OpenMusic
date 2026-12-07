//! Synced lyrics from LRCLIB (lrclib.net), a free lyrics database.

use crate::links;
use serde::Serialize;
use serde_json::Value;

const API: &str = "https://lrclib.net/api";
const AGENT: &str = "OpenMusic 0.1 (private music player)";
/// LRCLIB matches lengths within 2 seconds; a bit more allows for different encodes.
const SAME_LENGTH: f64 = 4.0;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Line {
    pub time: f64,
    pub text: String,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Lyrics {
    /// False when only plain text was found; the lines then have no real times.
    pub synced: bool,
    pub instrumental: bool,
    pub lines: Vec<Line>,
}

/// Reads LRC text: `[mm:ss.xx]words`, where one line may carry several times.
pub fn parse_lrc(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(after) = rest.strip_prefix('[') {
            let Some(end) = after.find(']') else { break };
            let tag = &after[..end];
            rest = &after[end + 1..];
            if let Some(t) = parse_time(tag) {
                times.push(t);
            }
        }
        let words = rest.trim();
        for time in times {
            lines.push(Line { time, text: words.to_string() });
        }
    }
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    lines
}

fn parse_time(tag: &str) -> Option<f64> {
    let (min, sec) = tag.split_once(':')?;
    let min: f64 = min.trim().parse().ok()?;
    let sec: f64 = sec.trim().parse().ok()?;
    (min >= 0.0 && (0.0..60.0).contains(&sec)).then_some(min * 60.0 + sec)
}

/// Spotify titles often carry the version: "Fever - Slowed", "Dream (Sped Up)".
/// Returns the plain title and whether the version changes the tempo.
fn plain_title(title: &str) -> (String, bool) {
    let lower = title.to_lowercase();
    let tempo = ["slowed", "sped up", "speed up", "nightcore", "reverb"]
        .iter()
        .any(|w| lower.contains(w));
    let mut plain = title.to_string();
    for sep in [" - ", " (", " ["] {
        if let Some(i) = plain.find(sep) {
            if i > 0 {
                plain.truncate(i);
            }
        }
    }
    (plain.trim().to_string(), tempo)
}

fn from_record(record: &Value, duration: f64, stretch: bool) -> Option<Lyrics> {
    if record["instrumental"].as_bool() == Some(true) {
        return Some(Lyrics { synced: false, instrumental: true, lines: Vec::new() });
    }
    if let Some(synced) = record["syncedLyrics"].as_str().filter(|s| !s.trim().is_empty()) {
        let mut lines = parse_lrc(synced);
        let theirs = record["duration"].as_f64().unwrap_or(0.0);
        if stretch && theirs > 0.0 && duration > 0.0 {
            // A slowed or sped up version is the same song at another speed.
            let ratio = duration / theirs;
            for line in &mut lines {
                line.time *= ratio;
            }
        }
        if !lines.is_empty() {
            return Some(Lyrics { synced: true, instrumental: false, lines });
        }
    }
    let plain = record["plainLyrics"].as_str()?;
    let lines: Vec<Line> = plain
        .lines()
        .map(|t| Line { time: 0.0, text: t.trim().to_string() })
        .collect();
    (!lines.is_empty()).then_some(Lyrics { synced: false, instrumental: false, lines })
}

fn get_json(url: &str) -> Result<Option<Value>, String> {
    let mut response = links::agent()
        .get(url)
        .header("User-Agent", AGENT)
        .call()
        .map_err(|e| format!("Can't reach the lyrics service: {e}"))?;
    let status = response.status().as_u16();
    if status == 404 {
        return Ok(None);
    }
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Can't read the lyrics: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("The lyrics service answered {status}"));
    }
    serde_json::from_str(&body)
        .map(Some)
        .map_err(|e| format!("Unexpected answer from the lyrics service: {e}"))
}

fn query(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect::<Vec<_>>()
        .join("&")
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

/// Picks the best search result: synced over plain, then the closest length.
fn best(results: &[Value], duration: f64, stretch: bool) -> Option<&Value> {
    let fits = |r: &&Value| {
        stretch || duration <= 0.0 || (r["duration"].as_f64().unwrap_or(0.0) - duration).abs() <= SAME_LENGTH
    };
    let distance = |r: &Value| (r["duration"].as_f64().unwrap_or(0.0) - duration).abs();
    results
        .iter()
        .filter(fits)
        .filter(|r| r["syncedLyrics"].as_str().is_some_and(|s| !s.is_empty()))
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        .or_else(|| results.iter().filter(fits).find(|r| r["plainLyrics"].as_str().is_some()))
}

pub fn find(title: &str, artist: &str, duration: f64) -> Result<Option<Lyrics>, String> {
    let (plain, stretch) = plain_title(title);
    let artist = artist.split(',').next().unwrap_or("").trim();
    if !artist.is_empty() && !stretch {
        let seconds = format!("{}", duration.round() as u64);
        let mut pairs = vec![("track_name", title), ("artist_name", artist)];
        if duration > 0.0 {
            pairs.push(("duration", seconds.as_str()));
        }
        if let Some(record) = get_json(&format!("{API}/get?{}", query(&pairs)))? {
            if let Some(found) = from_record(&record, duration, false) {
                return Ok(Some(found));
            }
        }
    }
    let mut pairs = vec![("track_name", plain.as_str())];
    if !artist.is_empty() {
        pairs.push(("artist_name", artist));
    }
    let results = get_json(&format!("{API}/search?{}", query(&pairs)))?
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    Ok(best(&results, duration, stretch).and_then(|r| from_record(r, duration, stretch)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_lrc_with_repeated_times() {
        let lines = parse_lrc("[ar:Someone]\n[00:12.50]Hello\n[00:05.00][01:00.00]Again\n[00:20.00]\n");
        let times: Vec<f64> = lines.iter().map(|l| l.time).collect();
        assert_eq!(times, vec![5.0, 12.5, 20.0, 60.0]);
        assert_eq!(lines[1].text, "Hello");
        assert_eq!(lines[2].text, "");
    }

    #[test]
    fn strips_versions_from_titles() {
        assert_eq!(plain_title("Fever - Slowed"), ("Fever".to_string(), true));
        assert_eq!(plain_title("Dream (Sped Up)"), ("Dream".to_string(), true));
        assert_eq!(plain_title("Nevada"), ("Nevada".to_string(), false));
        assert_eq!(plain_title("Love You Like A Love Song (feat. X)"), ("Love You Like A Love Song".to_string(), false));
    }

    #[test]
    fn stretches_timing_for_slowed_versions() {
        let record = json!({ "duration": 100.0, "syncedLyrics": "[00:10.00]a\n[00:50.00]b" });
        let l = from_record(&record, 125.0, true).unwrap();
        assert_eq!(l.lines[0].time, 12.5);
        assert_eq!(l.lines[1].time, 62.5);
    }

    #[test]
    fn prefers_synced_results_close_in_length() {
        let results = vec![
            json!({ "duration": 200.0, "plainLyrics": "x" }),
            json!({ "duration": 230.0, "syncedLyrics": "[00:01.00]far" }),
            json!({ "duration": 201.0, "syncedLyrics": "[00:01.00]near" }),
        ];
        let pick = best(&results, 200.0, false).unwrap();
        assert_eq!(pick["syncedLyrics"], "[00:01.00]near");
    }

    #[test]
    #[ignore = "needs the network"]
    fn finds_real_lyrics() {
        let l = find("Levels", "Avicii", 199.0).unwrap();
        println!("{l:?}");
    }
}

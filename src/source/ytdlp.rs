//! yt-dlp helpers: locating the binary, metadata/playlist resolution, and
//! resolving or piping the audio stream used for playback.
//!
//! All functions here are blocking and must be called from worker threads.

use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde_json::Value;
use ureq::http::header::{HeaderName, HeaderValue};

use super::{exe_dir, YoutubeEntry, YoutubeInfo};

/// Format selector: prefer AAC/M4A audio (Symphonia here has no Opus decoder),
/// then a plain MP4, then whatever is best.
pub const AUDIO_FORMAT: &str = "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/best[ext=mp4]/best";

/// Playlists expand to at most this many entries in the MVP.
pub const MAX_PLAYLIST_ENTRIES: usize = 300;

/// Longest error line surfaced to the UI.
const MAX_ERROR_CHARS: usize = 300;

/// A directly streamable audio URL plus the request headers yt-dlp recommends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStream {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

fn base_command(ytdlp: &Path) -> Command {
    let mut cmd = Command::new(ytdlp);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Hide the console window a console child would otherwise flash.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Locate yt-dlp: configured path (if non-empty and present), then `yt-dlp.exe`
/// beside the current exe, then `yt-dlp` on PATH (confirmed by running `--version`).
pub fn find_ytdlp(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        if path.is_file() {
            return Some(path);
        }
    }
    let beside = exe_dir().join(if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    });
    if beside.is_file() {
        return Some(beside);
    }
    let probe = base_command(Path::new("yt-dlp"))
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match probe {
        Ok(status) if status.success() => Some(PathBuf::from("yt-dlp")),
        _ => None,
    }
}

/// Strips ANSI escape sequences (CSI and OSC) from yt-dlp's coloured output.
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                // CSI: parameter/intermediate bytes until a final byte 0x40..=0x7e.
                for next in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                // OSC: runs until BEL or ST (ESC \).
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Turns yt-dlp stderr into one short readable line: the last `ERROR:` line if
/// there is one, otherwise the last non-empty line, with ANSI codes removed.
pub fn clean_ytdlp_error(stderr: &str) -> Option<String> {
    let cleaned = strip_ansi(stderr);
    let mut last_any: Option<&str> = None;
    let mut last_error: Option<&str> = None;
    for line in cleaned.split(['\n', '\r']) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match line.strip_prefix("ERROR:") {
            Some(rest) => {
                let rest = rest.trim();
                if rest.is_empty() {
                    continue;
                }
                last_any = Some(rest);
                last_error = Some(rest);
            }
            None => last_any = Some(line),
        }
    }
    last_error
        .or(last_any)
        .map(|line| truncate_chars(line, MAX_ERROR_CHARS))
}

/// Returns the error text only for lines yt-dlp marks as `ERROR:`.
fn error_only(line: &str) -> Option<String> {
    let cleaned = strip_ansi(line);
    for piece in cleaned.split('\r') {
        let piece = piece.trim();
        if let Some(rest) = piece.strip_prefix("ERROR:") {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(truncate_chars(rest, MAX_ERROR_CHARS));
            }
        }
    }
    None
}

fn spawn_failure(ytdlp: &Path, err: &io::Error) -> String {
    if err.kind() == io::ErrorKind::NotFound {
        format!(
            "yt-dlp was not found ({}); install it or set its path in Settings",
            ytdlp.display()
        )
    } else {
        format!("yt-dlp could not be started: {err}")
    }
}

/// Runs `yt-dlp --no-warnings --skip-download --dump-single-json <extra> -- <url>`
/// and parses the JSON from stdout.
fn run_dump_json(ytdlp: &Path, extra: &[&str], url: &str) -> Result<Value, String> {
    let mut cmd = base_command(ytdlp);
    cmd.args(["--no-warnings", "--skip-download", "--dump-single-json"]);
    cmd.args(extra);
    cmd.arg("--").arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = cmd.output().map_err(|err| spawn_failure(ytdlp, &err))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(match clean_ytdlp_error(&stderr) {
            Some(line) => format!("yt-dlp: {line}"),
            None => match output.status.code() {
                Some(code) => format!("yt-dlp failed with exit code {code}"),
                None => "yt-dlp was terminated".to_string(),
            },
        });
    }
    serde_json::from_slice::<Value>(&output.stdout).map_err(|err| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        match clean_ytdlp_error(&stderr) {
            Some(line) => format!("yt-dlp returned unreadable output ({err}); {line}"),
            None => format!("yt-dlp returned unreadable output: {err}"),
        }
    })
}

fn text_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn duration_ms(value: &Value) -> Option<u64> {
    let seconds = value.get("duration").and_then(Value::as_f64)?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some((seconds * 1000.0).round() as u64)
}

/// Blocking: resolve a YouTube video or playlist URL with yt-dlp.
pub fn resolve_youtube(url: &str, ytdlp: &str) -> Result<YoutubeInfo, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("No YouTube URL given".into());
    }
    let exe = find_ytdlp(ytdlp).ok_or_else(|| {
        "yt-dlp was not found; install it or set its path in Settings".to_string()
    })?;
    let value = run_dump_json(&exe, &["--flat-playlist"], url)?;
    parse_info(&value, url)
}

/// Maps a bare id (or relative path) from a flat playlist entry to a watch URL.
fn watch_url(raw: &str, id: Option<&str>) -> String {
    let raw = raw.trim();
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return raw.to_string();
    }
    if let Some(rest) = raw.strip_prefix('/') {
        return format!("https://www.youtube.com/{rest}");
    }
    let id = if raw.is_empty() {
        id.unwrap_or("")
    } else {
        raw
    };
    format!("https://www.youtube.com/watch?v={id}")
}

fn parse_entry(entry: &Value) -> Option<YoutubeEntry> {
    if !entry.is_object() {
        return None;
    }
    // Flat listings can nest channels/playlists; only individual videos count.
    if entry.get("entries").is_some() {
        return None;
    }
    if entry.get("_type").and_then(Value::as_str) == Some("playlist") {
        return None;
    }
    let id = text_field(entry, "id");
    let raw_url = text_field(entry, "url")
        .or_else(|| text_field(entry, "webpage_url"))
        .or_else(|| id.clone())?;
    let url = watch_url(&raw_url, id.as_deref());
    let title = text_field(entry, "title")
        .or_else(|| id.clone())
        .unwrap_or_else(|| "Untitled".to_string());
    let channel = text_field(entry, "channel").or_else(|| text_field(entry, "uploader"));
    let duration_ms = duration_ms(entry);
    Some(YoutubeEntry {
        url,
        title,
        channel,
        duration_ms,
    })
}

/// Interprets `yt-dlp --dump-single-json --flat-playlist` output.
pub fn parse_info(value: &Value, input_url: &str) -> Result<YoutubeInfo, String> {
    let kind = value.get("_type").and_then(Value::as_str).unwrap_or("");
    if kind == "playlist" || value.get("entries").is_some() {
        let title = text_field(value, "title").unwrap_or_else(|| "YouTube playlist".to_string());
        let entries = value
            .get("entries")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(parse_entry)
                    .take(MAX_PLAYLIST_ENTRIES)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        return Ok(YoutubeInfo::Playlist { title, entries });
    }
    if kind == "url"
        || (value.get("id").is_none()
            && value.get("url").is_none()
            && value.get("webpage_url").is_none())
    {
        return Err("yt-dlp did not return any video information for this URL".into());
    }
    let title = text_field(value, "title")
        .or_else(|| text_field(value, "fulltitle"))
        .unwrap_or_else(|| "Untitled".to_string());
    let channel = text_field(value, "channel").or_else(|| text_field(value, "uploader"));
    let duration_ms = duration_ms(value);
    let url = text_field(value, "webpage_url")
        .filter(|url| url.starts_with("http"))
        .or_else(|| {
            text_field(value, "id").map(|id| format!("https://www.youtube.com/watch?v={id}"))
        })
        .unwrap_or_else(|| input_url.to_string());
    Ok(YoutubeInfo::Video {
        title,
        channel,
        duration_ms,
        url,
    })
}

fn valid_header(name: &str, value: &str) -> bool {
    HeaderName::from_bytes(name.as_bytes()).is_ok() && HeaderValue::from_str(value).is_ok()
}

fn select_stream_url(value: &Value) -> Option<String> {
    if let Some(url) = text_field(value, "url").filter(|url| url.starts_with("http")) {
        return Some(url);
    }
    // Older/some yt-dlp layouts put the selected format under these keys.
    for key in ["requested_downloads", "requested_formats"] {
        if let Some(list) = value.get(key).and_then(Value::as_array) {
            for item in list {
                if let Some(url) = text_field(item, "url").filter(|url| url.starts_with("http")) {
                    return Some(url);
                }
            }
        }
    }
    None
}

/// Interprets `yt-dlp -J --no-playlist -f <AUDIO_FORMAT>` output.
///
/// `Ok(None)` means the video resolved but exposes no plain HTTP(S) audio URL
/// (e.g. only HLS/DASH manifests), so the caller should pipe yt-dlp's download.
pub fn parse_stream_info(value: &Value) -> Option<ResolvedStream> {
    let url = select_stream_url(value)?;
    let protocol = value
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("https");
    if !protocol.starts_with("http") {
        return None;
    }
    let mut headers = Vec::new();
    if let Some(map) = value.get("http_headers").and_then(Value::as_object) {
        for (name, value) in map {
            if let Some(text) = value.as_str() {
                if valid_header(name, text) {
                    headers.push((name.clone(), text.to_string()));
                }
            }
        }
    }
    Some(ResolvedStream { url, headers })
}

/// Blocking: get a direct HTTP(S) audio stream URL for `url` (video only).
///
/// - `Err(msg)`: yt-dlp failed (missing binary, unavailable video, network error).
/// - `Ok(None)`: resolved, but no directly streamable HTTP(S) audio URL.
pub fn resolve_stream(url: &str, ytdlp: &Path) -> Result<Option<ResolvedStream>, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("No YouTube URL given".into());
    }
    let value = run_dump_json(ytdlp, &["--no-playlist", "-f", AUDIO_FORMAT], url)?;
    Ok(parse_stream_info(&value))
}

/// A running `yt-dlp -f <AUDIO_FORMAT> -o - <url>` download, read from stdout.
pub struct YtdlpPipe {
    child: Child,
    stdout: ChildStdout,
    tail: Arc<Mutex<String>>,
    drain: Option<JoinHandle<()>>,
}

impl YtdlpPipe {
    pub fn spawn(url: &str, ytdlp: &Path) -> Result<Self, String> {
        let mut cmd = base_command(ytdlp);
        cmd.args([
            "--no-warnings",
            "--no-playlist",
            "--no-progress",
            "-f",
            AUDIO_FORMAT,
            "-o",
            "-",
            "--",
            url,
        ]);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|err| spawn_failure(ytdlp, &err))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "yt-dlp stdout was not captured".to_string())?;
        let tail = Arc::new(Mutex::new(String::new()));
        let drain = child.stderr.take().map(|stderr| {
            let tail = Arc::clone(&tail);
            std::thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if let Some(message) = error_only(&line) {
                        if let Ok(mut guard) = tail.lock() {
                            *guard = message;
                        }
                    }
                }
            })
        });
        Ok(Self {
            child,
            stdout,
            tail,
            drain,
        })
    }

    /// Shared handle to the last `ERROR:` line yt-dlp printed on stderr.
    pub fn tail_handle(&self) -> Arc<Mutex<String>> {
        Arc::clone(&self.tail)
    }
}

impl Read for YtdlpPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stdout.read(buf)
    }
}

impl Drop for YtdlpPipe {
    fn drop(&mut self) {
        // Stop the download when the decoder stops early (skip, stop, next track).
        let _ = self.child.kill();
        let _ = self.child.wait();
        // The stderr pipe closes with the process, so the drain thread ends here.
        if let Some(drain) = self.drain.take() {
            let _ = drain.join();
        }
    }
}

/// Reads the last yt-dlp error line captured by a pipe.
pub fn pipe_tail(tail: &Arc<Mutex<String>>) -> String {
    match tail.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_a_configured_ytdlp_path_that_exists() {
        let dir = crate::source::testutil::TempDir::new("ytdlp-find");
        let fake = dir.path().join("my-yt-dlp.exe");
        std::fs::write(&fake, b"not a real binary").unwrap();
        assert_eq!(find_ytdlp(&fake.to_string_lossy()), Some(fake));
        assert_eq!(find_ytdlp("   "), find_ytdlp(""));
    }

    #[test]
    fn missing_binary_reports_a_readable_error() {
        let err = run_dump_json(
            Path::new("Z:\\nope\\yt-dlp-missing.exe"),
            &[],
            "https://example.invalid",
        )
        .unwrap_err();
        assert!(err.contains("yt-dlp"), "{err}");
        assert!(
            err.contains("not found") || err.contains("started"),
            "{err}"
        );
    }

    #[test]
    fn clean_error_strips_ansi_and_picks_the_error_line() {
        let raw = "\u{1b}[0;33mWARNING:\u{1b}[0m something\r\n[info] Extracting URL\r\n\u{1b}[0;31mERROR:\u{1b}[0m [youtube] abc: Video unavailable\r\n";
        let cleaned = clean_ytdlp_error(raw).unwrap();
        assert_eq!(cleaned, "[youtube] abc: Video unavailable");
        assert_eq!(clean_ytdlp_error("  \r\n \n"), None);
        assert_eq!(
            clean_ytdlp_error("only an info line").unwrap(),
            "only an info line"
        );
    }

    #[test]
    fn long_error_lines_are_truncated() {
        let long = "x".repeat(500);
        let cleaned = clean_ytdlp_error(&long).unwrap();
        assert_eq!(cleaned.chars().count(), MAX_ERROR_CHARS);
        assert!(cleaned.ends_with('…'));
    }

    #[test]
    fn error_only_ignores_info_lines() {
        assert_eq!(error_only("[youtube] Extracting URL"), None);
        assert_eq!(
            error_only("ERROR: Video unavailable").unwrap(),
            "Video unavailable"
        );
    }

    #[test]
    fn parses_a_video_info() {
        let value = json!({
            "_type": "video",
            "id": "abc123",
            "title": "  A Song  ",
            "channel": "Some Channel",
            "uploader": "ignored",
            "duration": 213.4,
            "webpage_url": "https://www.youtube.com/watch?v=abc123"
        });
        let info = parse_info(&value, "https://youtu.be/abc123").unwrap();
        match info {
            YoutubeInfo::Video {
                title,
                channel,
                duration_ms,
                url,
            } => {
                assert_eq!(title, "A Song");
                assert_eq!(channel.as_deref(), Some("Some Channel"));
                assert_eq!(duration_ms, Some(213_400));
                assert_eq!(url, "https://www.youtube.com/watch?v=abc123");
            }
            other => panic!("expected video, got {other:?}"),
        }
    }

    #[test]
    fn video_falls_back_to_uploader_and_watch_url_from_id() {
        let value = json!({ "id": "xyz", "title": "T", "uploader": "Up", "duration": null });
        match parse_info(&value, "https://example.invalid").unwrap() {
            YoutubeInfo::Video {
                channel,
                duration_ms,
                url,
                ..
            } => {
                assert_eq!(channel.as_deref(), Some("Up"));
                assert_eq!(duration_ms, None);
                assert_eq!(url, "https://www.youtube.com/watch?v=xyz");
            }
            other => panic!("expected video, got {other:?}"),
        }
    }

    #[test]
    fn parses_a_flat_playlist_and_normalises_entries() {
        let value = json!({
            "_type": "playlist",
            "title": "Chill Mix",
            "entries": [
                { "id": "aaaaaaaaaaa", "url": "aaaaaaaaaaa", "title": "Bare id", "uploader": "U1", "duration": 100 },
                { "id": "bbbbbbbbbbb", "url": "https://www.youtube.com/watch?v=bbbbbbbbbbb", "title": "Full url", "channel": "C2", "duration": null },
                null,
                { "_type": "playlist", "title": "Nested", "entries": [] },
                { "id": "ccccccccccc", "url": "/watch?v=ccccccccccc", "title": "Relative" },
                { "id": "ddddddddddd", "title": "No url field" }
            ]
        });
        let info = parse_info(&value, "https://www.youtube.com/playlist?list=PL1").unwrap();
        match info {
            YoutubeInfo::Playlist { title, entries } => {
                assert_eq!(title, "Chill Mix");
                let urls: Vec<&str> = entries.iter().map(|entry| entry.url.as_str()).collect();
                assert_eq!(
                    urls,
                    vec![
                        "https://www.youtube.com/watch?v=aaaaaaaaaaa",
                        "https://www.youtube.com/watch?v=bbbbbbbbbbb",
                        "https://www.youtube.com/watch?v=ccccccccccc",
                        "https://www.youtube.com/watch?v=ddddddddddd",
                    ]
                );
                assert_eq!(entries[0].title, "Bare id");
                assert_eq!(entries[0].channel.as_deref(), Some("U1"));
                assert_eq!(entries[0].duration_ms, Some(100_000));
                assert_eq!(entries[1].channel.as_deref(), Some("C2"));
                assert_eq!(entries[1].duration_ms, None);
                assert_eq!(entries[2].channel, None);
            }
            other => panic!("expected playlist, got {other:?}"),
        }
    }

    #[test]
    fn playlist_entries_are_capped() {
        let entries: Vec<Value> = (0..400)
            .map(|i| json!({ "id": format!("id{i:09}"), "title": format!("Track {i}") }))
            .collect();
        let value = json!({ "_type": "playlist", "title": "Big", "entries": entries });
        match parse_info(&value, "https://www.youtube.com/playlist?list=PLbig").unwrap() {
            YoutubeInfo::Playlist { entries, .. } => {
                assert_eq!(entries.len(), MAX_PLAYLIST_ENTRIES)
            }
            other => panic!("expected playlist, got {other:?}"),
        }
    }

    #[test]
    fn parses_direct_stream_info_with_headers() {
        let value = json!({
            "url": "https://rr1.googlevideo.com/videoplayback?x=1",
            "protocol": "https",
            "http_headers": {
                "User-Agent": "Mozilla/5.0",
                "Bad Header": "nope",
                "X-Broken": "line\nbreak"
            }
        });
        let stream = parse_stream_info(&value).expect("direct stream");
        assert_eq!(stream.url, "https://rr1.googlevideo.com/videoplayback?x=1");
        assert_eq!(
            stream.headers,
            vec![("User-Agent".to_string(), "Mozilla/5.0".to_string())]
        );
    }

    #[test]
    fn non_http_streams_are_left_to_the_pipe() {
        let hls =
            json!({ "url": "https://example.invalid/master.m3u8", "protocol": "m3u8_native" });
        assert_eq!(parse_stream_info(&hls), None);
        let empty = json!({ "title": "no stream" });
        assert_eq!(parse_stream_info(&empty), None);
    }

    #[test]
    fn unplayable_input_is_an_error() {
        assert!(parse_info(&json!({ "title": "nothing here" }), "https://x").is_err());
        assert!(parse_info(&json!({ "_type": "url" }), "https://x").is_err());
    }
}

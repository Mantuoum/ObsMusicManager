//! yt-dlp helpers: locating the binary, metadata/playlist resolution, and
//! resolving or piping the audio stream used for playback.
//!
//! All functions here are blocking and must be called from worker threads.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;
use ureq::http::header::{HeaderName, HeaderValue};
use ureq::Agent;

use super::{exe_dir, YoutubeEntry, YoutubeInfo};

/// Format selector: AAC/MP4 only (Symphonia here has no Opus decoder). Every candidate
/// is constrained to an M4A/MP4 AAC stream; there is deliberately no unconstrained
/// `/best` fallback that could select Opus/WebM.
pub const AUDIO_FORMAT: &str =
    "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/best[ext=mp4][acodec^=mp4a]";

/// Clear error when the AAC/MP4-only selector matches nothing (e.g. a video that only
/// offers Opus/WebM audio).
const FORMAT_UNAVAILABLE_MESSAGE: &str =
    "No AAC/MP4 audio stream is available for this video (Opus/WebM is not supported)";

/// Playlists expand to at most this many entries in the MVP.
pub const MAX_PLAYLIST_ENTRIES: usize = 300;

/// Longest error line surfaced to the UI.
const MAX_ERROR_CHARS: usize = 300;

/// Official Windows x64 yt-dlp release (yt-dlp is public domain / Unlicense).
/// Downloaded at runtime; the app never bundles the binary.
const YTDLP_RELEASE_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";

const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_READ_STALL_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_GLOBAL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// `yt-dlp --version` prints one line and exits; never let verification hang.
const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
/// Metadata/`--dump-single-json` calls (resolve job, playback) must answer within this
/// long so a hung yt-dlp cannot pin a worker or playback thread forever.
const DUMP_JSON_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
/// yt-dlp's own per-socket network timeout (seconds), passed to every network call
/// (metadata dumps and the stdout download pipe) so a stalled API/CDN connection fails
/// cleanly instead of hanging, even while the stream is playing.
const SOCKET_TIMEOUT_SECS: &str = "20";
/// How often blocked pipe reads wake up to check the cancellation token.
#[cfg(windows)]
const PIPE_POLL_INTERVAL: Duration = Duration::from_millis(5);
/// Error message of a pipe read aborted by its cancellation token.
const CANCELLED_MESSAGE: &str = "yt-dlp stream cancelled";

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

/// Downloads the official Windows yt-dlp.exe release into `dest_dir` (blocking; worker thread only)
/// and verifies it with `--version`. Returns the full path to the installed exe.
pub fn install_ytdlp(dest_dir: &Path) -> Result<PathBuf, String> {
    let agent = download_agent(true);
    install_ytdlp_with(&agent, YTDLP_RELEASE_URL, dest_dir, &verify_ytdlp_exe)
}

fn ytdlp_exe_name() -> &'static str {
    if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    }
}

fn ytdlp_dest_path(dest_dir: &Path) -> PathBuf {
    dest_dir.join(ytdlp_exe_name())
}

fn ytdlp_tmp_path(dest_dir: &Path) -> PathBuf {
    dest_dir.join(format!("{}.tmp", ytdlp_exe_name()))
}

fn download_agent(use_env_proxy: bool) -> Agent {
    let mut config = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(DOWNLOAD_GLOBAL_TIMEOUT))
        .timeout_connect(Some(DOWNLOAD_CONNECT_TIMEOUT))
        .timeout_recv_response(Some(DOWNLOAD_RESPONSE_TIMEOUT))
        .timeout_per_read(Some(DOWNLOAD_READ_STALL_TIMEOUT))
        .user_agent(format!("obs-music-manager/{}", env!("CARGO_PKG_VERSION")));
    if !use_env_proxy {
        config = config.proxy(None);
    }
    config.build().into()
}

fn short_display(err: impl std::fmt::Display) -> String {
    truncate_chars(&err.to_string(), MAX_ERROR_CHARS)
}

/// Streams `url` into `dest` in small chunks (never holding the file in memory).
fn download_to_file(agent: &Agent, url: &str, dest: &Path) -> Result<u64, String> {
    let response = agent
        .get(url)
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|err| {
            format!(
                "Network error while downloading yt-dlp: {}",
                short_display(err)
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        let reason = status.canonical_reason().unwrap_or("error");
        return Err(format!(
            "Downloading yt-dlp failed: HTTP {} {reason}",
            status.as_u16()
        ));
    }
    let mut reader = response.into_body().into_reader();
    let mut file = fs::File::create(dest)
        .map_err(|err| format!("Could not create {}: {err}", dest.display()))?;
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    let mut total: u64 = 0;
    loop {
        let read = reader.read(&mut buf).map_err(|err| {
            format!(
                "Network error while downloading yt-dlp: {}",
                short_display(err)
            )
        })?;
        if read == 0 {
            break;
        }
        file.write_all(&buf[..read])
            .map_err(|err| format!("Could not write {}: {err}", dest.display()))?;
        total += read as u64;
    }
    if total == 0 {
        return Err("Downloading yt-dlp failed: the server returned an empty file".into());
    }
    let _ = file.flush();
    // Best effort: the rename is atomic, the data being durable is a bonus.
    let _ = file.sync_all();
    drop(file);
    Ok(total)
}

/// Runs `path --version` and returns the trimmed version string.
fn ytdlp_version(path: &Path) -> Result<String, String> {
    let mut cmd = base_command(path);
    cmd.arg("--version");
    let output = run_bounded(cmd, path, VERSION_TIMEOUT)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(match clean_ytdlp_error(&stderr) {
            Some(line) => format!("yt-dlp --version failed: {line}"),
            None => match output.status.code() {
                Some(code) => format!("yt-dlp --version failed with exit code {code}"),
                None => "yt-dlp --version was terminated".to_string(),
            },
        });
    }
    let version = trim_output(&output.stdout);
    if version.is_empty() {
        return Err("yt-dlp --version printed nothing".into());
    }
    Ok(version)
}

fn trim_output(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

fn verify_ytdlp_exe(path: &Path) -> Result<String, String> {
    ytdlp_version(path)
}

/// Spawns `cmd` with stdin closed and stdout/stderr piped, then waits at most `timeout`
/// for it to exit. `program` only feeds the readable message when spawning fails.
fn run_bounded(mut cmd: Command, program: &Path, timeout: Duration) -> Result<Output, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd.spawn().map_err(|err| spawn_failure(program, &err))?;
    wait_child_timeout(child, timeout)
}

/// Reads a pipe to EOF, or returns an empty buffer when the pipe was not captured.
fn read_pipe<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut buf);
    }
    buf
}

/// `yt-dlp did not respond within <timeout>`; whole seconds read as `60s`, short test
/// timeouts as `200ms`.
fn timeout_error(timeout: Duration) -> String {
    if timeout.subsec_nanos() == 0 {
        format!("yt-dlp did not respond within {}s", timeout.as_secs())
    } else {
        format!("yt-dlp did not respond within {}ms", timeout.as_millis())
    }
}

/// Polls `child` until it exits or `timeout` elapses. On timeout (or a wait error) the
/// child is killed and reaped before the error is returned.
fn wait_exit_timeout(child: &mut Child, timeout: Duration) -> Result<ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(timeout_error(timeout));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not wait for yt-dlp: {err}"));
            }
        }
    }
}

/// Waits for `child` to exit, killing it after `timeout`, and returns its captured
/// output. Stdout and stderr are drained concurrently on reader threads because JSON
/// output can be much larger than an OS pipe buffer — reading only after exit could
/// deadlock the child. The child is always reaped and both readers joined before
/// returning (including on timeout), so no thread or handle is leaked.
fn wait_child_timeout(mut child: Child, timeout: Duration) -> Result<Output, String> {
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || read_pipe(stdout_pipe));
    let stderr_reader = std::thread::spawn(move || read_pipe(stderr_pipe));

    let status = wait_exit_timeout(&mut child, timeout);
    // Whether the child exited or was killed and reaped, its pipe write ends are now
    // closed, so both readers reach EOF. Join them even on failure.
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    let status = status?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Download + verify + atomically install, with the verification hook injectable for tests.
fn install_ytdlp_with(
    agent: &Agent,
    url: &str,
    dest_dir: &Path,
    verify: &dyn Fn(&Path) -> Result<String, String>,
) -> Result<PathBuf, String> {
    fs::create_dir_all(dest_dir)
        .map_err(|err| format!("Could not create {}: {err}", dest_dir.display()))?;
    let dest = ytdlp_dest_path(dest_dir);
    let tmp = ytdlp_tmp_path(dest_dir);
    // A leftover temp file from an interrupted install is never trustworthy.
    let _ = fs::remove_file(&tmp);

    let outcome = (|| -> Result<PathBuf, String> {
        download_to_file(agent, url, &tmp)?;
        verify(&tmp).map_err(|err| format!("The downloaded yt-dlp did not work: {err}"))?;
        match fs::rename(&tmp, &dest) {
            Ok(()) => Ok(dest.clone()),
            Err(rename_err) => {
                // The destination may be held open by a running yt-dlp. Try moving the
                // old binary aside so the replacement is still atomic, and restore it
                // if that fails too.
                let old = dest_dir.join(format!("{}.old", ytdlp_exe_name()));
                let _ = fs::remove_file(&old);
                if dest.exists() && fs::rename(&dest, &old).is_ok() {
                    match fs::rename(&tmp, &dest) {
                        Ok(()) => {
                            let _ = fs::remove_file(&old);
                            return Ok(dest.clone());
                        }
                        Err(_) => {
                            let _ = fs::rename(&old, &dest);
                        }
                    }
                }
                Err(format!(
                    "Could not install {}: {}",
                    dest.display(),
                    short_display(rename_err)
                ))
            }
        }
    })();

    if outcome.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    outcome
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
/// bounded by `DUMP_JSON_TIMEOUT` and parses the JSON from stdout.
fn run_dump_json(ytdlp: &Path, extra: &[&str], url: &str) -> Result<Value, String> {
    run_dump_json_timeout(ytdlp, extra, url, DUMP_JSON_TIMEOUT)
}

/// Builds the metadata/stream-info dump command (`--dump-single-json`).
fn dump_json_command(ytdlp: &Path, extra: &[&str], url: &str) -> Command {
    let mut cmd = base_command(ytdlp);
    cmd.args([
        "--no-warnings",
        "--skip-download",
        "--dump-single-json",
        "--socket-timeout",
        SOCKET_TIMEOUT_SECS,
    ]);
    cmd.args(extra);
    cmd.arg("--").arg(url);
    cmd
}

/// Builds the stdout download pipe command (`-o -`).
fn pipe_command(ytdlp: &Path, url: &str) -> Command {
    let mut cmd = base_command(ytdlp);
    cmd.args([
        "--no-warnings",
        "--no-playlist",
        "--no-progress",
        "--socket-timeout",
        SOCKET_TIMEOUT_SECS,
        "-f",
        AUDIO_FORMAT,
        "-o",
        "-",
        "--",
        url,
    ]);
    cmd
}

/// `run_dump_json` with an injectable timeout (tests use a short deadline).
fn run_dump_json_timeout(
    ytdlp: &Path,
    extra: &[&str],
    url: &str,
    timeout: Duration,
) -> Result<Value, String> {
    let cmd = dump_json_command(ytdlp, extra, url);
    let output = run_bounded(cmd, ytdlp, timeout)?;
    interpret_dump_json(output)
}

/// Formats a non-zero `--dump-single-json` exit into a readable error. yt-dlp reports
/// `Requested format is not available` when the AAC/MP4-only selector matches nothing
/// (e.g. an Opus/WebM-only video), which is surfaced as a clear message.
fn dump_json_error(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    match clean_ytdlp_error(&stderr) {
        Some(line) if line.contains("Requested format is not available") => {
            FORMAT_UNAVAILABLE_MESSAGE.to_string()
        }
        Some(line) => format!("yt-dlp: {line}"),
        None => match output.status.code() {
            Some(code) => format!("yt-dlp failed with exit code {code}"),
            None => "yt-dlp was terminated".to_string(),
        },
    }
}

/// Turns a finished `--dump-single-json` process into parsed JSON or a readable error.
fn interpret_dump_json(output: Output) -> Result<Value, String> {
    if !output.status.success() {
        return Err(dump_json_error(&output));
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

/// Blocking: resolve a YouTube video or playlist URL with yt-dlp (bounded by
/// `DUMP_JSON_TIMEOUT`).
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

/// True when a yt-dlp format description is plainly one this build cannot decode
/// (Opus/Vorbis in WebM/Ogg, or no audio at all). Missing or unknown fields are allowed.
fn clearly_non_aac(value: &Value) -> bool {
    if let Some(ext) = text_field(value, "ext") {
        let ext = ext.to_ascii_lowercase();
        if matches!(ext.as_str(), "webm" | "opus" | "ogg" | "weba") {
            return true;
        }
    }
    if let Some(acodec) = text_field(value, "acodec") {
        let acodec = acodec.to_ascii_lowercase();
        if acodec == "none" || acodec.starts_with("opus") || acodec.starts_with("vorbis") {
            return true;
        }
    }
    false
}

/// Interprets `yt-dlp -J --no-playlist -f <AUDIO_FORMAT>` output.
///
/// `None` means the video resolved but exposes no plain HTTP(S) audio URL
/// (e.g. only HLS/DASH manifests), so the caller should pipe yt-dlp's download. A
/// result whose selected format is plainly non-AAC (e.g. Opus/WebM) is also rejected
/// here rather than handed to the decoder, which has no Opus support.
pub fn parse_stream_info(value: &Value) -> Option<ResolvedStream> {
    if clearly_non_aac(value) {
        return None;
    }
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

/// Turns a `--dump-single-json -f <AUDIO_FORMAT>` result into a direct stream. A result
/// whose selected format is plainly non-AAC (e.g. Opus/WebM) is an error rather than a
/// silent fallback, because the decoder here has no Opus support.
fn interpret_stream_info(value: &Value) -> Result<Option<ResolvedStream>, String> {
    if clearly_non_aac(value) {
        return Err(FORMAT_UNAVAILABLE_MESSAGE.to_string());
    }
    Ok(parse_stream_info(value))
}

/// Blocking: get a direct HTTP(S) audio stream URL for `url` (video only). Bounded by
/// `DUMP_JSON_TIMEOUT` so a hung yt-dlp cannot pin the playback thread.
///
/// - `Err(msg)`: yt-dlp failed (missing binary, unavailable video, network error,
///   timeout, or no AAC/MP4 audio stream such as an Opus/WebM-only video).
/// - `Ok(None)`: resolved, but no directly streamable HTTP(S) audio URL.
pub fn resolve_stream(url: &str, ytdlp: &Path) -> Result<Option<ResolvedStream>, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("No YouTube URL given".into());
    }
    let value = run_dump_json(ytdlp, &["--no-playlist", "-f", AUDIO_FORMAT], url)?;
    interpret_stream_info(&value)
}

/// A running `yt-dlp -f <AUDIO_FORMAT> -o - <url>` download, read from stdout.
///
/// Reads are cancellable: setting the token aborts a blocked read promptly with a
/// clear `io::Error` so the decoder thread can drop the pipe (which kills and reaps
/// the child) instead of lingering until yt-dlp exits or stalls forever.
pub struct YtdlpPipe {
    child: Child,
    stdout: Option<ChildStdout>,
    tail: Arc<Mutex<String>>,
    drain: Option<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
}

fn cancelled_error() -> io::Error {
    io::Error::other(CANCELLED_MESSAGE)
}

/// Waits until `stdout` has bytes available, EOF/broken pipe, or cancellation.
///
/// Returns the number of bytes currently available, `0` on EOF/broken pipe, or a
/// cancellation error once `cancel` is set. Polls `PeekNamedPipe` so a stalled child
/// can never pin the decoder thread in a blocking `ReadFile`.
#[cfg(windows)]
fn wait_for_stdout(stdout: &ChildStdout, cancel: &AtomicBool) -> io::Result<usize> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Pipes::PeekNamedPipe;

    let handle = HANDLE(stdout.as_raw_handle());
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(cancelled_error());
        }
        let mut available: u32 = 0;
        // SAFETY: `handle` is the live stdout pipe handle borrowed from `stdout`;
        // PeekNamedPipe only queries the number of buffered bytes.
        match unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut available), None) } {
            Ok(()) => {
                if available > 0 {
                    return Ok(available as usize);
                }
            }
            Err(_) => {
                // Broken/closed pipe: report EOF unless cancellation raced in.
                if cancel.load(Ordering::Acquire) {
                    return Err(cancelled_error());
                }
                return Ok(0);
            }
        }
        std::thread::sleep(PIPE_POLL_INTERVAL);
    }
}

impl YtdlpPipe {
    /// Spawns `yt-dlp` downloading `url` to stdout; `cancel` aborts blocked reads.
    pub fn spawn(url: &str, ytdlp: &Path, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        Self::spawn_command(pipe_command(ytdlp, url), ytdlp, cancel)
    }

    /// Spawns an arbitrary command with piped stdout/stderr as a cancellable pipe.
    /// Tests use this to run a local stalling child without touching the network.
    fn spawn_command(
        mut cmd: Command,
        program: &Path,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|err| spawn_failure(program, &err))?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("yt-dlp stdout was not captured".to_string());
        };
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
            stdout: Some(stdout),
            tail,
            drain,
            cancel,
        })
    }

    /// Shared handle to the last `ERROR:` line yt-dlp printed on stderr.
    pub fn tail_handle(&self) -> Arc<Mutex<String>> {
        Arc::clone(&self.tail)
    }
}

impl Read for YtdlpPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err(cancelled_error());
        }
        let Some(stdout) = self.stdout.as_mut() else {
            return Ok(0);
        };
        #[cfg(windows)]
        {
            let available = wait_for_stdout(stdout, &self.cancel)?;
            if available == 0 {
                return Ok(0);
            }
            if self.cancel.load(Ordering::Acquire) {
                return Err(cancelled_error());
            }
        }
        #[cfg(not(windows))]
        {
            // No portable peek API: rely on the pre-read cancellation check.
            if self.cancel.load(Ordering::Acquire) {
                return Err(cancelled_error());
            }
        }
        stdout.read(buf)
    }
}

impl Drop for YtdlpPipe {
    fn drop(&mut self) {
        // Stop the download when the decoder stops early (skip, stop, next track).
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Close the read end, then join the drain thread: the child is reaped and both
        // pipe write ends are closed, so the stderr reader reaches EOF promptly.
        self.stdout.take();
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

    #[test]
    fn single_entry_playlist_parses() {
        let value = json!({
            "_type": "playlist",
            "title": "One Song",
            "entries": [{ "id": "onlyone1234", "title": "Solo" }]
        });
        match parse_info(&value, "https://www.youtube.com/playlist?list=PLone").unwrap() {
            YoutubeInfo::Playlist { title, entries } => {
                assert_eq!(title, "One Song");
                assert_eq!(entries.len(), 1);
                assert_eq!(
                    entries[0].url,
                    "https://www.youtube.com/watch?v=onlyone1234"
                );
            }
            other => panic!("expected playlist, got {other:?}"),
        }
    }

    #[test]
    fn audio_format_only_selects_aac_mp4_candidates() {
        assert_eq!(
            AUDIO_FORMAT,
            "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/best[ext=mp4][acodec^=mp4a]"
        );
        for selector in AUDIO_FORMAT.split('/').map(str::trim) {
            assert_ne!(selector, "best", "unconstrained /best fallback");
            assert_ne!(selector, "bestaudio", "unconstrained /bestaudio fallback");
            assert!(selector.contains('['), "selector {selector} has no filter");
            assert!(
                selector.contains("m4a") || selector.contains("mp4a"),
                "selector {selector} is not AAC/MP4 constrained"
            );
        }
    }

    #[cfg(windows)]
    fn exit_status(code: u32) -> ExitStatus {
        use std::os::windows::process::ExitStatusExt;
        ExitStatusExt::from_raw(code)
    }

    #[cfg(unix)]
    fn exit_status(code: i32) -> ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        ExitStatusExt::from_raw(code)
    }

    fn output_with(status: ExitStatus, stdout: &[u8], stderr: &[u8]) -> Output {
        Output {
            status,
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        }
    }

    #[test]
    fn format_unavailable_error_is_reported_clearly() {
        let output = output_with(
            exit_status(1),
            b"",
            b"ERROR: [youtube] abc123: Requested format is not available. Use --list-formats for a list of available formats\n",
        );
        let err = interpret_dump_json(output).unwrap_err();
        assert_eq!(err, FORMAT_UNAVAILABLE_MESSAGE);
        assert!(err.contains("AAC/MP4"), "{err}");
        assert!(err.contains("Opus/WebM"), "{err}");
    }

    #[test]
    fn other_ytdlp_failures_stay_readable() {
        let output = output_with(
            exit_status(1),
            b"",
            b"\x1b[0;31mERROR:\x1b[0m [youtube] xyz: Video unavailable\n",
        );
        let err = interpret_dump_json(output).unwrap_err();
        assert_eq!(err, "yt-dlp: [youtube] xyz: Video unavailable");

        let silent = output_with(exit_status(2), b"", b"");
        let err = interpret_dump_json(silent).unwrap_err();
        assert_eq!(err, "yt-dlp failed with exit code 2");
    }

    #[test]
    fn non_aac_streams_are_rejected() {
        let opus = json!({
            "url": "https://rr1.googlevideo.com/videoplayback?x=1",
            "protocol": "https",
            "ext": "webm",
            "acodec": "opus"
        });
        assert_eq!(parse_stream_info(&opus), None);
        let err = interpret_stream_info(&opus).unwrap_err();
        assert_eq!(err, FORMAT_UNAVAILABLE_MESSAGE);

        let webpage_opus = json!({
            "url": "https://rr1.googlevideo.com/videoplayback?x=1",
            "protocol": "https",
            "acodec": "opus"
        });
        assert_eq!(parse_stream_info(&webpage_opus), None);

        let aac = json!({
            "url": "https://rr1.googlevideo.com/videoplayback?x=1",
            "protocol": "https",
            "ext": "m4a",
            "acodec": "mp4a.40.2"
        });
        let stream = interpret_stream_info(&aac)
            .expect("AAC is accepted")
            .expect("direct stream");
        assert_eq!(stream.url, "https://rr1.googlevideo.com/videoplayback?x=1");
    }

    // -----------------------------------------------------------------------
    // yt-dlp auto-install (local mock HTTP server; no GitHub access)
    // -----------------------------------------------------------------------

    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct MockServer {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        log: Arc<Mutex<Vec<String>>>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start(status: u16, body: Vec<u8>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
            let addr = listener.local_addr().expect("local addr");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let stop = Arc::new(AtomicBool::new(false));
            let log = Arc::new(Mutex::new(Vec::new()));
            let thread_stop = Arc::clone(&stop);
            let thread_log = Arc::clone(&log);
            let handle = std::thread::spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let body = body.clone();
                            let log = Arc::clone(&thread_log);
                            std::thread::spawn(move || {
                                let _ = answer(stream, status, body, log);
                            });
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            MockServer {
                addr,
                stop,
                log,
                handle: Some(handle),
            }
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{}", self.addr, path)
        }

        fn requests(&self) -> Vec<String> {
            self.log
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn answer(
        mut stream: TcpStream,
        status: u16,
        body: Vec<u8>,
        log: Arc<Mutex<Vec<String>>>,
    ) -> io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
            if buf.len() > 32 * 1024 {
                return Ok(());
            }
        }
        let head = String::from_utf8_lossy(&buf);
        let request_line = head.lines().next().unwrap_or("").to_string();
        if let Ok(mut guard) = log.lock() {
            guard.push(request_line);
        }
        let reason = match status {
            200 => "OK",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "Error",
        };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(&body)?;
        stream.flush()?;
        Ok(())
    }

    fn stub_payload(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    const INSTALL_ATTEMPTS: usize = 4;
    const INSTALL_RETRY_DELAY: Duration = Duration::from_millis(20);

    /// True when `err` is a transient loopback socket failure (not an HTTP status,
    /// empty-body or verification error) that can occasionally occur under a heavily
    /// loaded parallel test run.
    fn is_transient_socket_error(err: &str) -> bool {
        let lower = err.to_ascii_lowercase();
        [
            "os error 10053",
            "os error 10054",
            "os error 10060",
            "connection reset",
            "connection aborted",
            "connection refused",
            "established connection was aborted",
            "forcibly closed",
            "broken pipe",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
    }

    /// Runs `attempt` (which starts a fresh mock server per call) up to
    /// `INSTALL_ATTEMPTS` times, retrying only when the returned error is a transient
    /// socket error. Non-transient outcomes and the last attempt are returned as-is so
    /// the caller's assertions fail loudly on a real regression.
    fn retry_transient_install<T>(
        mut attempt: impl FnMut() -> Result<T, String>,
    ) -> Result<T, String> {
        for tries in 1..=INSTALL_ATTEMPTS {
            let outcome = attempt();
            let transient = matches!(&outcome, Err(err) if is_transient_socket_error(err));
            if !transient || tries == INSTALL_ATTEMPTS {
                return outcome;
            }
            std::thread::sleep(INSTALL_RETRY_DELAY);
        }
        unreachable!("the last attempt always returns")
    }

    #[test]
    fn install_downloads_verifies_and_replaces_the_exe() {
        let dir = crate::source::testutil::TempDir::new("ytdlp-install-ok");
        let payload = stub_payload(70_000);
        let dest = ytdlp_dest_path(dir.path());
        let tmp = ytdlp_tmp_path(dir.path());
        let verify = |path: &Path| -> Result<String, String> {
            let bytes = fs::read(path).map_err(|err| err.to_string())?;
            if bytes == payload {
                Ok("2026.01.01".into())
            } else {
                Err("unexpected bytes".into())
            }
        };
        let (installed, requests) = retry_transient_install(|| {
            // Pretend an older install was already present; it must be replaced.
            fs::write(&dest, b"old version").unwrap();
            fs::write(&tmp, b"stale temp").unwrap();
            let server = MockServer::start(200, payload.clone());
            let agent = download_agent(false);
            let installed = install_ytdlp_with(
                &agent,
                &server.url("/release/yt-dlp.exe"),
                dir.path(),
                &verify,
            )?;
            Ok((installed, server.requests()))
        })
        .expect("install succeeds");

        assert_eq!(installed, dest);
        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert!(!tmp.exists(), "temp file must be gone after install");
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert!(
            requests[0].starts_with("GET /release/yt-dlp.exe HTTP/1.1"),
            "{requests:?}"
        );
    }

    #[test]
    fn install_reports_http_status_and_cleans_up() {
        let dir = crate::source::testutil::TempDir::new("ytdlp-install-404");
        let err = retry_transient_install(|| {
            let server = MockServer::start(404, b"not found".to_vec());
            let agent = download_agent(false);
            let verify = |_: &Path| -> Result<String, String> {
                panic!("verification must not run when the download fails")
            };
            install_ytdlp_with(&agent, &server.url("/yt-dlp.exe"), dir.path(), &verify)
        })
        .expect_err("HTTP 404 must fail");
        assert!(err.contains("404"), "{err}");
        assert!(err.contains("HTTP"), "{err}");
        assert!(!ytdlp_dest_path(dir.path()).exists());
        assert!(!ytdlp_tmp_path(dir.path()).exists());
    }

    #[test]
    fn install_rejects_an_empty_download() {
        let dir = crate::source::testutil::TempDir::new("ytdlp-install-empty");
        let err = retry_transient_install(|| {
            let server = MockServer::start(200, Vec::new());
            let agent = download_agent(false);
            let verify = |_: &Path| -> Result<String, String> {
                panic!("verification must not run on empty")
            };
            install_ytdlp_with(&agent, &server.url("/yt-dlp.exe"), dir.path(), &verify)
        })
        .expect_err("empty body must fail");
        assert!(err.contains("empty"), "{err}");
        assert!(!ytdlp_dest_path(dir.path()).exists());
        assert!(!ytdlp_tmp_path(dir.path()).exists());
    }

    #[test]
    fn failed_verification_leaves_no_temp_or_destination() {
        let dir = crate::source::testutil::TempDir::new("ytdlp-install-verify");
        let err = retry_transient_install(|| {
            let server = MockServer::start(200, stub_payload(1_000));
            let agent = download_agent(false);
            let verify = |_: &Path| -> Result<String, String> {
                Err("yt-dlp --version failed: boom".into())
            };
            install_ytdlp_with(&agent, &server.url("/yt-dlp.exe"), dir.path(), &verify)
        })
        .expect_err("failed verification must fail the install");
        assert!(err.contains("boom"), "{err}");
        assert!(!ytdlp_dest_path(dir.path()).exists());
        assert!(!ytdlp_tmp_path(dir.path()).exists());
    }

    #[test]
    fn version_check_reports_readable_errors() {
        let missing =
            ytdlp_version(Path::new(r"Z:\nope\yt-dlp-missing.exe")).expect_err("missing binary");
        assert!(missing.contains("yt-dlp"), "{missing}");

        let dir = crate::source::testutil::TempDir::new("ytdlp-verify");
        let fake = dir
            .path()
            .join(if cfg!(windows) { "fake.exe" } else { "fake" });
        fs::write(&fake, b"this is not an executable").unwrap();
        let err = verify_ytdlp_exe(&fake).expect_err("a text file is not yt-dlp");
        assert!(err.contains("yt-dlp"), "{err}");
    }

    /// A command that would run far longer than the test deadline.
    fn sleeping_command() -> Command {
        if cfg!(windows) {
            let mut cmd = Command::new("ping");
            cmd.args(["-n", "30", "127.0.0.1"]);
            cmd
        } else {
            let mut cmd = Command::new("sleep");
            cmd.arg("30");
            cmd
        }
    }

    /// A command that writes well over an OS pipe buffer (4 KB) to stdout.
    fn large_output_command() -> Command {
        if cfg!(windows) {
            let mut cmd = Command::new("cmd");
            cmd.args([
                "/C",
                "for /L %i in (1,1,800) do @echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            ]);
            cmd
        } else {
            let mut cmd = Command::new("sh");
            cmd.args([
                "-c",
                "yes xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx | head -n 800",
            ]);
            cmd
        }
    }

    #[test]
    fn bounded_command_times_out_a_sleeping_child() {
        let start = Instant::now();
        let err = run_bounded(
            sleeping_command(),
            Path::new("sleeping-child"),
            Duration::from_millis(200),
        )
        .expect_err("a sleeping child must time out");
        assert_eq!(err, "yt-dlp did not respond within 200ms");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "timeout returned too late: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn bounded_command_drains_large_output_without_deadlocking() {
        let output = run_bounded(
            large_output_command(),
            Path::new("large-output-child"),
            Duration::from_secs(10),
        )
        .expect("large output must be drained concurrently, not deadlock");
        assert!(output.status.success(), "child failed: {:?}", output.status);
        assert!(
            output.stdout.len() > 8192,
            "stdout was not fully captured: {} bytes",
            output.stdout.len()
        );
    }

    #[test]
    fn install_paths_live_in_the_target_directory() {
        let dir = Path::new(r"C:\stub\yt-dlp-dir");
        let dest = ytdlp_dest_path(dir);
        let tmp = ytdlp_tmp_path(dir);
        assert_eq!(dest.parent(), Some(dir));
        assert_eq!(tmp.parent(), Some(dir));
        assert_eq!(
            dest.file_name().unwrap().to_string_lossy(),
            ytdlp_exe_name()
        );
        assert_eq!(
            tmp.file_name().unwrap().to_string_lossy(),
            format!("{}.tmp", ytdlp_exe_name())
        );
        if cfg!(windows) {
            assert_eq!(ytdlp_exe_name(), "yt-dlp.exe");
        } else {
            assert_eq!(ytdlp_exe_name(), "yt-dlp");
        }
    }

    #[test]
    fn network_commands_carry_a_socket_timeout() {
        let mut commands = vec![
            dump_json_command(
                Path::new("yt-dlp"),
                &["--no-playlist"],
                "https://example.invalid/v",
            ),
            pipe_command(Path::new("yt-dlp"), "https://example.invalid/v"),
        ];
        for cmd in &mut commands {
            let args: Vec<String> = cmd
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            let pos = args
                .iter()
                .position(|arg| arg == "--socket-timeout")
                .unwrap_or_else(|| panic!("missing --socket-timeout in {args:?}"));
            assert_eq!(
                args.get(pos + 1).map(String::as_str),
                Some(SOCKET_TIMEOUT_SECS),
                "{args:?}"
            );
        }
        let pipe_args: Vec<String> = commands[1]
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            pipe_args.iter().any(|arg| arg == AUDIO_FORMAT),
            "{pipe_args:?}"
        );
        assert!(
            pipe_args
                .windows(2)
                .any(|pair| pair[0] == "-o" && pair[1] == "-"),
            "{pipe_args:?}"
        );
    }

    #[cfg(windows)]
    fn silent_sleep_command() -> Command {
        // A direct child that keeps stdout open without writing anything: the read
        // below would otherwise block for 30 seconds.
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 30",
        ]);
        cmd
    }

    #[cfg(windows)]
    fn process_is_alive(pid: u32) -> bool {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        const STILL_ACTIVE: u32 = 259;
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return false;
        };
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) }.is_ok();
        let _ = unsafe { CloseHandle(handle) };
        ok && code == STILL_ACTIVE
    }

    #[test]
    #[cfg(windows)]
    fn stalled_pipe_read_is_cancelled_and_child_is_reaped() {
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let mut pipe = YtdlpPipe::spawn_command(
            silent_sleep_command(),
            Path::new("stalled-mock-child"),
            Arc::clone(&cancel),
        )
        .expect("spawn stalled mock child");
        let pid = pipe.child.id();
        assert!(process_is_alive(pid), "mock child exited before the test");

        let setter = {
            let cancel = Arc::clone(&cancel);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(120));
                cancel.store(true, Ordering::SeqCst);
            })
        };
        let mut buf = [0u8; 64];
        let err = pipe
            .read(&mut buf)
            .expect_err("a cancelled stalled read must return promptly");
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert!(err.to_string().contains("cancelled"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "cancellation took {:?}",
            started.elapsed()
        );
        setter.join().expect("cancel setter thread");

        // Subsequent reads also fail immediately instead of blocking.
        assert!(pipe.read(&mut buf).is_err());

        drop(pipe);
        let deadline = Instant::now() + Duration::from_secs(2);
        while process_is_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !process_is_alive(pid),
            "mock child {pid} was left running after drop"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "test took too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    #[ignore = "live network: downloads the real yt-dlp release from GitHub"]
    fn live_install_ytdlp() {
        let dir = crate::source::testutil::TempDir::new("ytdlp-live-install");
        let path = install_ytdlp(dir.path()).expect("download and install yt-dlp");
        let version = ytdlp_version(&path).expect("run installed yt-dlp --version");
        println!("installed yt-dlp {version} at {}", path.display());
        assert!(!version.is_empty());
        assert!(path.is_file());
    }
}

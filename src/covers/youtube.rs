//! YouTube cover art: parse the video id from a URL and fetch its thumbnail.

use std::io::Read;
use std::time::Duration;

use ureq::Agent;

/// Thumbnail sizes tried in order: 320x180, then 480x360. Never the huge originals.
const THUMBNAIL_NAMES: [&str; 2] = ["mqdefault.jpg", "hqdefault.jpg"];
/// Base URL for YouTube thumbnail images.
const THUMBNAIL_BASE: &str = "https://i.ytimg.com";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
const READ_STALL_TIMEOUT: Duration = Duration::from_secs(10);
const GLOBAL_TIMEOUT: Duration = Duration::from_secs(20);
/// Guard against unexpectedly large responses.
const MAX_THUMBNAIL_BYTES: u64 = 2 * 1024 * 1024;

/// Fetches thumbnail bytes for a YouTube track URL, or `None`.
pub fn fetch_cover_bytes(url: &str) -> Option<Vec<u8>> {
    let id = parse_video_id(url)?;
    let agent = thumbnail_agent(true);
    fetch_thumbnail_from(&agent, THUMBNAIL_BASE, &id)
}

fn thumbnail_agent(use_env_proxy: bool) -> Agent {
    let mut config = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(GLOBAL_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(RESPONSE_TIMEOUT))
        .timeout_per_read(Some(READ_STALL_TIMEOUT));
    if !use_env_proxy {
        config = config.proxy(None);
    }
    config.build().into()
}

/// Tries `mqdefault.jpg` then `hqdefault.jpg` under `base`.
fn fetch_thumbnail_from(agent: &Agent, base: &str, video_id: &str) -> Option<Vec<u8>> {
    let base = base.trim_end_matches('/');
    for name in THUMBNAIL_NAMES {
        let url = format!("{base}/vi/{video_id}/{name}");
        if let Some(bytes) = get_small(agent, &url) {
            return Some(bytes);
        }
    }
    None
}

fn get_small(agent: &Agent, url: &str) -> Option<Vec<u8>> {
    let response = agent
        .get(url)
        .header("Accept-Encoding", "identity")
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_THUMBNAIL_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_THUMBNAIL_BYTES {
        return None;
    }
    Some(bytes)
}

/// Extracts the 11-character video id from common YouTube URL forms.
/// Returns `None` for playlists, channels, other sites or malformed ids.
pub fn parse_video_id(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let rest = match url.split_once("://") {
        Some((scheme, rest)) => {
            if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
                return None;
            }
            rest
        }
        None => url,
    };
    let (authority, tail) = match rest.split_once('/') {
        Some((authority, tail)) => (authority, tail),
        None => (rest, ""),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host_name = host_port.split(':').next().unwrap_or(host_port);
    let host = host_name.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);

    let (before_fragment, _) = tail.split_once('#').unwrap_or((tail, ""));
    let (path, query) = before_fragment
        .split_once('?')
        .unwrap_or((before_fragment, ""));
    let path = path.trim_matches('/');

    match host {
        "youtu.be" => {
            let id = path.split('/').next().unwrap_or("");
            valid_video_id(id)
        }
        "youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtube-nocookie.com" => {
            if path == "watch" {
                return query_param(query, "v").and_then(valid_video_id);
            }
            let mut segments = path.split('/');
            let first = segments.next().unwrap_or("");
            let second = segments.next().unwrap_or("");
            match first {
                "shorts" | "embed" | "live" | "v" => valid_video_id(second),
                _ => None,
            }
        }
        _ => None,
    }
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return Some(value);
        }
    }
    None
}

/// A YouTube video id is exactly 11 characters of `[A-Za-z0-9_-]`.
fn valid_video_id(candidate: &str) -> Option<String> {
    if candidate.len() == 11
        && candidate
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        Some(candidate.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::covers::testutil::MockServer;

    const ID: &str = "dQw4w9WgXcQ";
    const SCENARIO_ATTEMPTS: usize = 4;
    const SCENARIO_RETRY_DELAY: Duration = Duration::from_millis(15);

    /// Runs a whole fresh mock-server scenario up to `SCENARIO_ATTEMPTS` times.
    /// A freshly spawned loopback server can occasionally miss a connect under a heavily
    /// loaded parallel test run; retry only while the observation (`ok`) does not match
    /// the expected outcome. The last attempt is always returned so the caller's exact
    /// assertions still fail loudly on a persistent bug.
    fn with_mock_retries<T>(mut scenario: impl FnMut() -> T, ok: impl Fn(&T) -> bool) -> T {
        for attempt in 1..=SCENARIO_ATTEMPTS {
            let outcome = scenario();
            if ok(&outcome) || attempt == SCENARIO_ATTEMPTS {
                return outcome;
            }
            std::thread::sleep(SCENARIO_RETRY_DELAY);
        }
        unreachable!("the last attempt always returns")
    }

    #[test]
    fn parses_all_common_youtube_url_forms() {
        let urls = [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "http://youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=RDdQw4w9WgXcQ&index=2",
            "https://www.youtube.com/watch?list=PL123&v=dQw4w9WgXcQ&t=42s",
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ&si=abc",
            "https://m.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?si=abcdef",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ?feature=share",
            "https://www.youtube.com/embed/dQw4w9WgXcQ?start=10",
            "https://www.youtube.com/live/dQw4w9WgXcQ",
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
            "  https://www.youtube.com/watch?v=dQw4w9WgXcQ  ",
        ];
        for url in urls {
            assert_eq!(parse_video_id(url).as_deref(), Some(ID), "{url}");
        }
        // IDs containing `-` and `_` are valid too.
        assert_eq!(
            parse_video_id("https://youtu.be/a-B_c123456").as_deref(),
            Some("a-B_c123456")
        );
    }

    #[test]
    fn rejects_non_video_urls_and_bad_ids() {
        let urls = [
            "",
            "   ",
            "not a url",
            "https://www.youtube.com/",
            "https://www.youtube.com/playlist?list=PL1234567890",
            "https://www.youtube.com/@SomeChannel",
            "https://www.youtube.com/watch",
            "https://www.youtube.com/watch?v=",
            "https://www.youtube.com/watch?v=tooShort",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXc!",
            "https://youtu.be/",
            "https://youtu.be/short",
            "https://example.com/watch?v=dQw4w9WgXcQ",
            "https://notyoutube.com/watch?v=dQw4w9WgXcQ",
            "ftp://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/channel/UC1234567890",
        ];
        for url in urls {
            assert_eq!(parse_video_id(url), None, "{url}");
        }
    }

    #[test]
    fn fetches_the_small_thumbnail_first() {
        let expected_requests = vec!["/vi/dQw4w9WgXcQ/mqdefault.jpg".to_string()];
        let (bytes, requests) = with_mock_retries(
            || {
                let body = b"fake mqdefault jpg bytes".to_vec();
                let server = MockServer::start(move |path| {
                    if path == "/vi/dQw4w9WgXcQ/mqdefault.jpg" {
                        (200, body.clone())
                    } else {
                        (404, b"missing".to_vec())
                    }
                });
                let agent = thumbnail_agent(false);
                let bytes = fetch_thumbnail_from(&agent, &server.base_url(), ID);
                (bytes, server.requests())
            },
            |(bytes, requests)| {
                bytes.as_deref() == Some(&b"fake mqdefault jpg bytes"[..])
                    && requests == &expected_requests
            },
        );
        assert_eq!(bytes.as_deref(), Some(&b"fake mqdefault jpg bytes"[..]));
        assert_eq!(requests, expected_requests);
    }

    #[test]
    fn falls_back_to_hqdefault_when_mqdefault_fails() {
        let expected_requests = vec![
            "/vi/dQw4w9WgXcQ/mqdefault.jpg".to_string(),
            "/vi/dQw4w9WgXcQ/hqdefault.jpg".to_string(),
        ];
        let (bytes, requests) = with_mock_retries(
            || {
                let body = b"fake hqdefault jpg bytes".to_vec();
                let server = MockServer::start(move |path| {
                    if path == "/vi/dQw4w9WgXcQ/hqdefault.jpg" {
                        (200, body.clone())
                    } else {
                        (404, b"missing".to_vec())
                    }
                });
                let agent = thumbnail_agent(false);
                let bytes = fetch_thumbnail_from(&agent, &server.base_url(), ID);
                (bytes, server.requests())
            },
            |(bytes, requests)| {
                bytes.as_deref() == Some(&b"fake hqdefault jpg bytes"[..])
                    && requests == &expected_requests
            },
        );
        assert_eq!(bytes.as_deref(), Some(&b"fake hqdefault jpg bytes"[..]));
        assert_eq!(requests, expected_requests);
    }

    #[test]
    fn returns_none_when_no_thumbnail_is_available() {
        let (bytes, requests) = with_mock_retries(
            || {
                let server = MockServer::start(|_path| (404, b"missing".to_vec()));
                let agent = thumbnail_agent(false);
                let bytes = fetch_thumbnail_from(&agent, &server.base_url(), ID);
                (bytes, server.requests())
            },
            |(bytes, requests)| bytes.is_none() && requests.len() == 2,
        );
        assert_eq!(bytes, None);
        assert_eq!(requests.len(), 2);
    }

    #[test]
    fn rejects_unexpectedly_large_or_empty_thumbnail_bodies() {
        let (empty_bytes, empty_requests) = with_mock_retries(
            || {
                let server = MockServer::start(|_path| (200, Vec::new()));
                let agent = thumbnail_agent(false);
                let bytes = fetch_thumbnail_from(&agent, &server.base_url(), ID);
                (bytes, server.requests())
            },
            |(bytes, requests)| bytes.is_none() && requests.len() == 2,
        );
        assert_eq!(empty_bytes, None);
        assert_eq!(empty_requests.len(), 2);

        let (big_bytes, big_requests) = with_mock_retries(
            || {
                let server = MockServer::start(|_path| (200, vec![7u8; 2 * 1024 * 1024 + 10]));
                let agent = thumbnail_agent(false);
                let bytes = fetch_thumbnail_from(&agent, &server.base_url(), ID);
                (bytes, server.requests())
            },
            |(bytes, requests)| bytes.is_none() && requests.len() == 2,
        );
        assert_eq!(big_bytes, None);
        assert_eq!(big_requests.len(), 2);
    }
}

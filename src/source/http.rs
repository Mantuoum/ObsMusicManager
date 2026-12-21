//! HTTP media source for Symphonia over `ureq` 3 with byte-range seeking.
//!
//! The source never buffers the resource: it keeps at most one response body
//! open and reads from it directly. A seek drops the active response and the
//! next read issues a fresh `Range: bytes=N-` request, so memory is flat for
//! any track length.

use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;

use symphonia::core::io::MediaSource;
use ureq::{Agent, BodyReader};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(20);
/// A stalled body read fails after this long instead of hanging the decoder thread.
const READ_STALL_TIMEOUT: Duration = Duration::from_secs(20);

/// Buffer length handed to `MediaSourceStream` for any source.
pub const SOURCE_BUFFER_BYTES: usize = 64 * 1024;

struct Active {
    body: BodyReader<'static>,
    /// Bytes to discard from `body` when the server ignored `Range` and
    /// answered `200 OK` with the whole resource.
    skip: u64,
}

/// Seekable Symphonia `MediaSource` over an HTTP(S) URL.
pub struct HttpMediaSource {
    agent: Agent,
    url: String,
    headers: Vec<(String, String)>,
    total_len: Option<u64>,
    /// Logical byte offset of the next byte `read` will return.
    pos: u64,
    active: Option<Active>,
    /// The resource is known to have no more bytes at `pos`.
    at_end: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentRange {
    start: Option<u64>,
    end: Option<u64>,
    total: Option<u64>,
}

/// Parses `Content-Range: bytes A-B/T` or `bytes */T` (`T` may be `*`).
fn parse_content_range(value: &str) -> Option<ContentRange> {
    let value = value.trim();
    let rest = value.strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let total = match total.trim() {
        "*" => None,
        other => Some(other.parse::<u64>().ok()?),
    };
    let range = range.trim();
    if range == "*" {
        return Some(ContentRange {
            start: None,
            end: None,
            total,
        });
    }
    let (start, end) = range.split_once('-')?;
    Some(ContentRange {
        start: Some(start.trim().parse::<u64>().ok()?),
        end: Some(end.trim().parse::<u64>().ok()?),
        total,
    })
}

fn header_str<'a>(headers: &'a ureq::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn unexpected_eof() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "media stream ended before its reported length",
    )
}

impl HttpMediaSource {
    /// Opens `url` and performs the initial request; on return the byte length is
    /// known when the server reported one.
    pub fn open(url: &str, headers: &[(String, String)]) -> io::Result<Self> {
        Self::open_inner(url, headers, true)
    }

    fn open_inner(
        url: &str,
        headers: &[(String, String)],
        use_env_proxy: bool,
    ) -> io::Result<Self> {
        let url = url.trim();
        if url.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty media URL",
            ));
        }
        let mut config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RESPONSE_TIMEOUT))
            .timeout_per_read(Some(READ_STALL_TIMEOUT));
        if !use_env_proxy {
            config = config.proxy(None);
        }
        let agent: Agent = config.build().into();
        let mut source = HttpMediaSource {
            agent,
            url: url.to_string(),
            headers: headers.to_vec(),
            total_len: None,
            pos: 0,
            active: None,
            at_end: false,
        };
        source.start_request(0)?;
        Ok(source)
    }

    /// Issues `Range: bytes={start}-` and keeps the response body as the active reader.
    fn start_request(&mut self, start: u64) -> io::Result<()> {
        self.active = None;
        self.at_end = false;
        let mut req = self
            .agent
            .get(&self.url)
            .header("Range", format!("bytes={start}-"))
            .header("Accept-Encoding", "identity");
        for (name, value) in &self.headers {
            let lower = name.to_ascii_lowercase();
            if lower == "range" || lower == "accept-encoding" {
                continue;
            }
            req = req.header(name.as_str(), value.as_str());
        }
        let resp = req
            .call()
            .map_err(|err| io::Error::other(format!("network error: {err}")))?;
        let status = resp.status();
        let content_range =
            header_str(resp.headers(), "content-range").and_then(parse_content_range);
        let content_length = header_str(resp.headers(), "content-length")
            .and_then(|value| value.trim().parse::<u64>().ok());

        match status.as_u16() {
            206 => {
                let range = content_range.ok_or_else(|| {
                    io::Error::other("HTTP 206 response without a valid Content-Range")
                })?;
                if let Some(got) = range.start {
                    if got != start {
                        return Err(io::Error::other(format!(
                            "HTTP range mismatch: asked for byte {start}, got {got}"
                        )));
                    }
                }
                if let Some(total) = range.total {
                    self.total_len = Some(total);
                } else if let (None, Some(len)) = (self.total_len, content_length) {
                    // Open-ended range: the body length covers `start..` of the resource.
                    self.total_len = Some(start.saturating_add(len));
                }
                if self.total_len.is_some_and(|total| start >= total) {
                    self.at_end = true;
                    return Ok(());
                }
                self.active = Some(Active {
                    body: resp.into_body().into_reader(),
                    skip: 0,
                });
                Ok(())
            }
            200 => {
                // The server ignored Range and sent the whole resource from byte 0.
                if self.total_len.is_none() {
                    self.total_len = content_length;
                }
                if self.total_len.is_some_and(|total| start >= total) {
                    self.at_end = true;
                    return Ok(());
                }
                self.active = Some(Active {
                    body: resp.into_body().into_reader(),
                    skip: start,
                });
                Ok(())
            }
            416 => {
                // The requested range starts past the end of the resource.
                if let Some(total) = content_range.and_then(|range| range.total) {
                    self.total_len = Some(total);
                }
                if start == 0 && self.total_len != Some(0) {
                    return Err(io::Error::other("HTTP 416 Range Not Satisfiable"));
                }
                self.at_end = true;
                Ok(())
            }
            _ => Err(io::Error::other(format!(
                "HTTP {status} while opening the media stream"
            ))),
        }
    }
}

impl Read for HttpMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.at_end {
                return Ok(0);
            }
            if let Some(total) = self.total_len {
                if self.pos >= total {
                    self.active = None;
                    return Ok(0);
                }
            }
            if self.active.is_none() {
                self.start_request(self.pos)?;
                continue;
            }

            // Discard leading bytes when the server answered 200 to a later offset.
            let skip = match self.active.as_ref() {
                Some(active) if active.skip > 0 => active.skip,
                Some(_) => 0,
                None => continue,
            };
            if skip > 0 {
                let want = skip.min(buf.len() as u64) as usize;
                let outcome = match self.active.as_mut() {
                    Some(active) => active.body.read(&mut buf[..want]),
                    None => continue,
                };
                match outcome {
                    Ok(0) => {
                        self.active = None;
                        if self.total_len.is_some_and(|total| self.pos < total) {
                            return Err(unexpected_eof());
                        }
                        self.at_end = true;
                        return Ok(0);
                    }
                    Ok(n) => {
                        if let Some(active) = self.active.as_mut() {
                            active.skip -= n as u64;
                        }
                        continue;
                    }
                    Err(err) => {
                        self.active = None;
                        return Err(io::Error::new(
                            err.kind(),
                            format!("network error while reading media: {err}"),
                        ));
                    }
                }
            }

            let outcome = match self.active.as_mut() {
                Some(active) => active.body.read(buf),
                None => continue,
            };
            return match outcome {
                Ok(0) => {
                    self.active = None;
                    if self.total_len.is_some_and(|total| self.pos < total) {
                        return Err(unexpected_eof());
                    }
                    self.at_end = true;
                    Ok(0)
                }
                Ok(n) => {
                    self.pos += n as u64;
                    Ok(n)
                }
                Err(err) => {
                    // Drop the broken response; a later read reopens at `pos` with a Range request.
                    self.active = None;
                    Err(io::Error::new(
                        err.kind(),
                        format!("network error while reading media: {err}"),
                    ))
                }
            };
        }
    }
}

impl Seek for HttpMediaSource {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target: i128 = match from {
            SeekFrom::Start(offset) => offset as i128,
            SeekFrom::Current(delta) => self.pos as i128 + delta as i128,
            SeekFrom::End(delta) => match self.total_len {
                Some(total) => total as i128 + delta as i128,
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "media length is unknown; cannot seek from the end",
                    ))
                }
            },
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek to a negative position",
            ));
        }
        let target = target.min(u64::MAX as i128) as u64;
        if target == self.pos && self.active.is_some() {
            return Ok(self.pos);
        }
        // Release the current response; the next read opens a new Range request.
        self.active = None;
        self.pos = target;
        self.at_end = false;
        Ok(self.pos)
    }
}

impl MediaSource for HttpMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.total_len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{CHANNELS, SAMPLE_RATE};
    use crate::source::decode::Decoder;
    use crate::source::testutil::{self, TempDir};
    use std::io::Write;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};

    type ResponseParts<'a> = (String, Vec<(String, String)>, Option<&'a [u8]>);

    #[derive(Clone)]
    enum Reply {
        Serve {
            body: Arc<Vec<u8>>,
            honor_range: bool,
        },
        Status(u16),
    }

    struct TestServer {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        log: Arc<Mutex<Vec<String>>>,
        handle: Option<JoinHandle<()>>,
    }

    impl TestServer {
        fn start(reply: Reply) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
            let addr = listener.local_addr().expect("local addr");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let stop = Arc::new(AtomicBool::new(false));
            let log = Arc::new(Mutex::new(Vec::new()));
            let thread_stop = Arc::clone(&stop);
            let thread_log = Arc::clone(&log);
            let handle = thread::spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let reply = reply.clone();
                            let log = Arc::clone(&thread_log);
                            thread::spawn(move || {
                                let _ = handle_client(stream, reply, log);
                            });
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            TestServer {
                addr,
                stop,
                log,
                handle: Some(handle),
            }
        }

        fn url(&self) -> String {
            format!("http://{}/audio", self.addr)
        }

        fn requests(&self) -> Vec<String> {
            self.log
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default()
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn parse_range(value: &str) -> Option<(u64, Option<u64>)> {
        let spec = value.trim().strip_prefix("bytes=")?;
        let (start, end) = spec.split_once('-')?;
        let start = start.trim().parse::<u64>().ok()?;
        let end = match end.trim() {
            "" => None,
            other => Some(other.parse::<u64>().ok()?),
        };
        Some((start, end))
    }

    fn handle_client(
        mut stream: TcpStream,
        reply: Reply,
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
        let head = String::from_utf8_lossy(&buf).into_owned();
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or("").to_string();
        let mut range_header: Option<String> = None;
        let mut range = None;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                if name.trim().eq_ignore_ascii_case("range") {
                    range_header = Some(value.trim().to_string());
                    range = parse_range(value.trim());
                }
            }
        }
        if let Ok(mut log) = log.lock() {
            log.push(format!(
                "{request_line} | range={}",
                range_header.as_deref().unwrap_or("-")
            ));
        }

        let (status_line, headers, body): ResponseParts<'_> = match &reply {
            Reply::Status(code) => (
                format!("HTTP/1.1 {code} Error"),
                vec![("Content-Length".into(), "0".into())],
                None,
            ),
            Reply::Serve { body, honor_range } => {
                let total = body.len() as u64;
                if *honor_range {
                    if let Some((start, end)) = range {
                        if start >= total {
                            (
                                "HTTP/1.1 416 Range Not Satisfiable".into(),
                                vec![
                                    ("Content-Range".into(), format!("bytes */{total}")),
                                    ("Content-Length".into(), "0".into()),
                                ],
                                None,
                            )
                        } else {
                            let last = end.unwrap_or(total - 1).min(total - 1);
                            let slice = &body[start as usize..=last as usize];
                            (
                                "HTTP/1.1 206 Partial Content".into(),
                                vec![
                                    (
                                        "Content-Range".into(),
                                        format!("bytes {start}-{last}/{total}"),
                                    ),
                                    ("Content-Length".into(), slice.len().to_string()),
                                    ("Accept-Ranges".into(), "bytes".into()),
                                ],
                                Some(slice),
                            )
                        }
                    } else {
                        (
                            "HTTP/1.1 200 OK".into(),
                            vec![
                                ("Content-Length".into(), total.to_string()),
                                ("Accept-Ranges".into(), "bytes".into()),
                            ],
                            Some(&body[..]),
                        )
                    }
                } else {
                    // Deliberately ignores Range: always the whole resource as 200.
                    (
                        "HTTP/1.1 200 OK".into(),
                        vec![("Content-Length".into(), total.to_string())],
                        Some(&body[..]),
                    )
                }
            }
        };

        let mut head = format!(
            "{status_line}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n"
        );
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        if let Some(body) = body {
            // The client may close early after reading what it needs.
            let _ = stream.write_all(body);
        }
        let _ = stream.flush();
        Ok(())
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn parses_content_range_headers() {
        assert_eq!(
            parse_content_range("bytes 0-1023/4096"),
            Some(ContentRange {
                start: Some(0),
                end: Some(1023),
                total: Some(4096)
            })
        );
        assert_eq!(
            parse_content_range("bytes 100-199/*"),
            Some(ContentRange {
                start: Some(100),
                end: Some(199),
                total: None
            })
        );
        assert_eq!(
            parse_content_range("bytes */4096"),
            Some(ContentRange {
                start: None,
                end: None,
                total: Some(4096)
            })
        );
        assert_eq!(parse_content_range("nonsense"), None);
        assert_eq!(parse_content_range("bytes 1-2"), None);
    }

    #[test]
    fn reads_and_seeks_use_range_requests() {
        let data = Arc::new(pattern(200_000));
        let server = TestServer::start(Reply::Serve {
            body: Arc::clone(&data),
            honor_range: true,
        });
        let mut source =
            HttpMediaSource::open_inner(&server.url(), &[], false).expect("open source");

        assert!(source.is_seekable());
        assert_eq!(source.byte_len(), Some(data.len() as u64));

        let mut buf = [0u8; 100];
        source.read_exact(&mut buf).unwrap();
        assert_eq!(&buf[..], &data[..100]);

        assert_eq!(source.seek(SeekFrom::Start(5_000)).unwrap(), 5_000);
        let mut mid = [0u8; 64];
        source.read_exact(&mut mid).unwrap();
        assert_eq!(&mid[..], &data[5_000..5_064]);

        assert_eq!(source.seek(SeekFrom::Current(100)).unwrap(), 5_164);
        let mut after = [0u8; 32];
        source.read_exact(&mut after).unwrap();
        assert_eq!(&after[..], &data[5_164..5_196]);

        let tail_start = data.len() - 10;
        assert_eq!(source.seek(SeekFrom::End(-10)).unwrap(), tail_start as u64);
        let mut tail = [0u8; 10];
        source.read_exact(&mut tail).unwrap();
        assert_eq!(&tail[..], &data[tail_start..]);
        assert_eq!(
            source.read(&mut tail).unwrap(),
            0,
            "EOF after the last byte"
        );

        // Back to the start: a fresh request serves the bytes again.
        assert_eq!(source.seek(SeekFrom::Start(0)).unwrap(), 0);
        let mut head = [0u8; 16];
        source.read_exact(&mut head).unwrap();
        assert_eq!(&head[..], &data[..16]);

        let log = server.requests();
        assert!(
            log.iter().any(|line| line.contains("range=bytes=0-")),
            "{log:?}"
        );
        assert!(
            log.iter().any(|line| line.contains("range=bytes=5000-")),
            "{log:?}"
        );
        assert!(
            log.iter().any(|line| line.contains("range=bytes=5164-")),
            "{log:?}"
        );
        assert!(
            log.iter()
                .any(|line| line.contains(&format!("range=bytes={tail_start}-"))),
            "{log:?}"
        );
        assert!(
            log.iter().all(|line| line.contains("GET /audio")),
            "{log:?}"
        );
    }

    #[test]
    fn seeks_still_work_when_the_server_ignores_range() {
        let data = Arc::new(pattern(120_000));
        let server = TestServer::start(Reply::Serve {
            body: Arc::clone(&data),
            honor_range: false,
        });
        let mut source =
            HttpMediaSource::open_inner(&server.url(), &[], false).expect("open source");

        assert_eq!(source.byte_len(), Some(data.len() as u64));
        let mut buf = [0u8; 10];
        source.read_exact(&mut buf).unwrap();
        assert_eq!(&buf[..], &data[..10]);

        assert_eq!(source.seek(SeekFrom::Start(40_000)).unwrap(), 40_000);
        let mut mid = [0u8; 32];
        source.read_exact(&mut mid).unwrap();
        assert_eq!(&mid[..], &data[40_000..40_032]);

        assert_eq!(source.seek(SeekFrom::Start(0)).unwrap(), 0);
        let mut head = [0u8; 16];
        source.read_exact(&mut head).unwrap();
        assert_eq!(&head[..], &data[..16]);

        // Every response was a 200, so seeks had to discard the prefix.
        assert!(server
            .requests()
            .iter()
            .all(|line| line.contains("bytes=0-") || line.contains("bytes=40000-")));
    }

    #[test]
    fn seeking_past_the_end_reads_nothing() {
        let data = Arc::new(pattern(10_000));
        let server = TestServer::start(Reply::Serve {
            body: Arc::clone(&data),
            honor_range: true,
        });
        let mut source =
            HttpMediaSource::open_inner(&server.url(), &[], false).expect("open source");
        let end = data.len() as u64;

        assert_eq!(source.seek(SeekFrom::End(0)).unwrap(), end);
        let mut buf = [0u8; 8];
        assert_eq!(source.read(&mut buf).unwrap(), 0);

        assert_eq!(source.seek(SeekFrom::Start(end + 50)).unwrap(), end + 50);
        assert_eq!(source.read(&mut buf).unwrap(), 0);

        assert!(source.seek(SeekFrom::Current(-100_000)).is_err());
        assert!(source.seek(SeekFrom::Start(0)).is_ok());
        source.read_exact(&mut buf).unwrap();
        assert_eq!(&buf[..], &data[..8]);
    }

    #[test]
    fn error_statuses_become_readable_errors() {
        for code in [403u16, 404, 500] {
            let server = TestServer::start(Reply::Status(code));
            let err = match HttpMediaSource::open_inner(&server.url(), &[], false) {
                Ok(_) => panic!("HTTP {code} must fail"),
                Err(err) => err,
            };
            let message = err.to_string();
            assert!(message.contains(&code.to_string()), "{message}");
            assert!(message.contains("HTTP"), "{message}");
        }
        assert!(HttpMediaSource::open_inner("   ", &[], false).is_err());
    }

    #[test]
    fn decodes_an_m4a_stream_over_http() {
        let dir = TempDir::new("http-m4a");
        let path = dir.path().join("tone.m4a");
        testutil::make_m4a_44k_stereo(&path, 1.5);
        let bytes = Arc::new(std::fs::read(&path).expect("read fixture"));
        let server = TestServer::start(Reply::Serve {
            body: Arc::clone(&bytes),
            honor_range: true,
        });

        let mut decoder = Decoder::open_http(&server.url(), &[]).expect("probe http m4a");
        let mut samples = Vec::new();
        let mut block = Vec::new();
        loop {
            block.clear();
            if !decoder.next_block(&mut block).expect("decode http m4a") {
                break;
            }
            samples.extend_from_slice(&block);
        }
        block.clear();
        decoder.flush(&mut block);
        samples.extend_from_slice(&block);

        let frames = samples.len() / CHANNELS;
        let expected = 1.5 * SAMPLE_RATE as f32;
        assert!(
            (frames as f32 - expected).abs() < 0.12 * SAMPLE_RATE as f32,
            "frames {frames}, expected about {expected}"
        );
        assert!(samples.iter().all(|sample| sample.is_finite()));
        let peak = samples
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.05, "peak {peak}");
        assert!(
            server
                .requests()
                .iter()
                .any(|line| line.contains("range=bytes=")),
            "HTTP source must use Range requests: {:?}",
            server.requests()
        );
    }

    #[test]
    fn decodes_a_wav_stream_over_http() {
        let dir = TempDir::new("http-wav");
        let path = dir.path().join("tone.wav");
        testutil::make_wav_44k_mono(&path, 2.0);
        let bytes = Arc::new(std::fs::read(&path).expect("read fixture"));
        let server = TestServer::start(Reply::Serve {
            body: Arc::clone(&bytes),
            honor_range: true,
        });

        let mut decoder = Decoder::open_http(&server.url(), &[]).expect("probe http wav");
        let mut samples = Vec::new();
        let mut block = Vec::new();
        loop {
            block.clear();
            if !decoder.next_block(&mut block).expect("decode http wav") {
                break;
            }
            samples.extend_from_slice(&block);
        }
        block.clear();
        decoder.flush(&mut block);
        samples.extend_from_slice(&block);

        let frames = samples.len() / CHANNELS;
        let expected = (2.0 * SAMPLE_RATE as f32) as usize;
        assert!(
            (frames as i64 - expected as i64).abs() <= 2,
            "frames {frames}, expected {expected}"
        );
    }
}

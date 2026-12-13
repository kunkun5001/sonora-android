//! Serving local files to another Sonora on the same network during a Connect handoff.
//!
//! The published Connect state carries a URL per local track; this is the tiny HTTP server
//! behind those URLs. It only runs while a local track is published (plus a grace period so
//! the receiving device can finish downloading after the sender lets go), every URL carries
//! a random token, and only the exact files handed to [`serve`] are readable.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long the server stays up after the last publish that named a local file, so a
/// receiver that is still downloading when the sender stops does not lose the file.
const GRACE: Duration = Duration::from_secs(180);

struct Share {
    token: String,
    port: u16,
    files: Mutex<HashMap<String, PathBuf>>,
    last_serve: Mutex<Instant>,
}

static SHARE: OnceLock<Mutex<Option<Arc<Share>>>> = OnceLock::new();

fn share_slot() -> &'static Mutex<Option<Arc<Share>>> {
    SHARE.get_or_init(|| Mutex::new(None))
}

/// Publishes `paths` for download and returns the URL each one answers on. Calling again
/// with the same files returns the same URLs; calling with none leaves the server up for
/// the grace period and then it stops itself.
pub fn serve(paths: &[PathBuf]) -> HashMap<PathBuf, String> {
    if paths.is_empty() {
        return HashMap::new();
    }
    let share = {
        let mut slot = share_slot().lock().unwrap();
        match slot.as_ref() {
            Some(share) => share.clone(),
            None => match start() {
                Some(share) => {
                    *slot = Some(share.clone());
                    share
                }
                None => return HashMap::new(),
            },
        }
    };
    *share.last_serve.lock().unwrap() = Instant::now();
    let host = lan_address();
    let mut urls = HashMap::new();
    let mut files = share.files.lock().unwrap();
    for path in paths {
        let key = key_of(path);
        files.insert(key.clone(), path.clone());
        urls.insert(
            path.clone(),
            format!("http://{host}:{}/{}/{key}", share.port, share.token),
        );
    }
    urls
}

fn start() -> Option<Arc<Share>> {
    let listener = TcpListener::bind("0.0.0.0:0").ok()?;
    listener.set_nonblocking(true).ok()?;
    let port = listener.local_addr().ok()?.port();
    let share = Arc::new(Share {
        token: token(),
        port,
        files: Mutex::new(HashMap::new()),
        last_serve: Mutex::new(Instant::now()),
    });
    let worker = share.clone();
    std::thread::Builder::new()
        .name("sonora-local-share".into())
        .spawn(move || accept(listener, worker))
        .ok()?;
    log::info!("local-share: serving on port {port}");
    Some(share)
}

fn accept(listener: TcpListener, share: Arc<Share>) {
    loop {
        if share.last_serve.lock().unwrap().elapsed() > GRACE {
            let mut slot = share_slot().lock().unwrap();
            if slot
                .as_ref()
                .is_some_and(|current| current.token == share.token)
            {
                *slot = None;
            }
            log::info!("local-share: stopped");
            return;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let share = share.clone();
                std::thread::spawn(move || answer(stream, &share));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return,
        }
    }
}

fn answer(mut stream: TcpStream, share: &Share) {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok();
    let mut request = [0u8; 4096];
    let read = stream.read(&mut request).unwrap_or(0);
    let request = String::from_utf8_lossy(&request[..read]);
    let mut lines = request.lines();
    let Some(target) = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
    else {
        return refuse(&mut stream, "400 Bad Request");
    };
    let range = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("range")
            .then(|| value.trim().to_owned())
    });
    let mut parts = target.trim_start_matches('/').splitn(2, '/');
    let (Some(token), Some(key)) = (parts.next(), parts.next()) else {
        return refuse(&mut stream, "404 Not Found");
    };
    if token != share.token {
        return refuse(&mut stream, "403 Forbidden");
    }
    let Some(path) = share.files.lock().unwrap().get(key).cloned() else {
        return refuse(&mut stream, "404 Not Found");
    };
    *share.last_serve.lock().unwrap() = Instant::now();
    send_file(&mut stream, &path, range.as_deref());
}

fn send_file(stream: &mut TcpStream, path: &Path, range: Option<&str>) {
    let Ok(mut file) = std::fs::File::open(path) else {
        return refuse(stream, "404 Not Found");
    };
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let (start, end) = match range.and_then(|range| parse_range(range, size)) {
        Some(span) => span,
        None => (0, size.saturating_sub(1)),
    };
    let length = end.saturating_sub(start) + u64::from(size > 0);
    let status = if start == 0 && end + 1 >= size {
        "200 OK"
    } else {
        "206 Partial Content"
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {length}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{size}\r\nConnection: close\r\n\r\n",
        content_type(path)
    );
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    use std::io::{Seek, SeekFrom};
    if file.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut left = length;
    let mut buffer = [0u8; 64 * 1024];
    while left > 0 {
        let want = (buffer.len() as u64).min(left) as usize;
        match file.read(&mut buffer[..want]) {
            Ok(0) | Err(_) => return,
            Ok(got) => {
                if stream.write_all(&buffer[..got]).is_err() {
                    return;
                }
                left -= got as u64;
            }
        }
    }
}

fn parse_range(range: &str, size: u64) -> Option<(u64, u64)> {
    let span = range.strip_prefix("bytes=")?.split(',').next()?;
    let (from, to) = span.split_once('-')?;
    let start: u64 = from.trim().parse().ok()?;
    if start >= size {
        return None;
    }
    let end = match to.trim() {
        "" => size - 1,
        to => to.parse::<u64>().ok()?.min(size - 1),
    };
    (end >= start).then_some((start, end))
}

fn refuse(stream: &mut TcpStream, status: &str) {
    let _ = stream.write_all(
        format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
    );
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

/// This machine's address on the local network, found by asking the routing table which
/// interface would carry traffic out. Nothing is sent.
fn lan_address() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("8.8.8.8:80")?;
            socket.local_addr()
        })
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

fn key_of(path: &Path) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn token() -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    let first = hasher.finish();
    first.hash(&mut hasher);
    format!("{first:016x}{:016x}", hasher.finish())
}

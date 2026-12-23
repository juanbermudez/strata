//! Local preview host runner for `strata dev`.

use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    time::Duration,
};

use strata_app::{AppConfig, HeadlessHostApp, HostApp, NativeMcpConfig};
use strata_render::FramePacket;
use strata_server::{ServerConfig, ShardDrainState};

use crate::{mcp, FIXTURE_TICKS, USAGE};

#[derive(Default)]
pub struct Preview {
    pub ticks: u64,
}

impl HostApp for Preview {
    fn step(&mut self) {
        self.ticks += 1;
    }
    fn frame(&self) -> FramePacket<'_> {
        FramePacket::triangles(
            &[[-0.5, -0.5, 0.], [0.5, -0.5, 0.], [0., 0.5, 0.]],
            [0., 0., 0., 1.],
        )
    }
}

pub fn run(mut args: &[&str]) -> Result<(), String> {
    let mut port = None;
    let mut ticks = None;
    let mut headless = false;
    let mut bind = None;
    let mut token = None;
    let mut project = None;
    let mut allow_writes = false;
    let mut requests = None;
    while !args.is_empty() {
        args = match args {
            ["--port", value, rest @ ..] if port.is_none() => {
                port = Some(value.parse().map_err(|_| "invalid port")?);
                rest
            }
            ["--headless", rest @ ..] if !headless => {
                headless = true;
                rest
            }
            ["--ticks", value, rest @ ..] if ticks.is_none() => {
                ticks = Some(value.parse().map_err(|_| "invalid ticks")?);
                rest
            }
            ["--mcp", value, rest @ ..] if bind.is_none() => {
                bind = Some(
                    value
                        .parse::<SocketAddr>()
                        .map_err(|_| "invalid MCP address")?,
                );
                rest
            }
            ["--mcp-token", value, rest @ ..] if token.is_none() => {
                token = Some((*value).to_owned());
                rest
            }
            ["--project", value, rest @ ..] if project.is_none() => {
                project = Some(PathBuf::from(value));
                rest
            }
            ["--allow-writes", rest @ ..] if !allow_writes => {
                allow_writes = true;
                rest
            }
            ["--mcp-requests", value, rest @ ..] if requests.is_none() => {
                requests = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| "invalid MCP request count")?,
                );
                rest
            }
            _ => return Err(USAGE.into()),
        };
    }
    let dev_port = port.unwrap_or(0);
    ServerConfig {
        bind: ([127, 0, 0, 1], dev_port).into(),
        max_clients: 1,
        drain: ShardDrainState::Ok,
    }
    .validate()
    .map_err(|e| e.to_string())?;
    if !headless && ticks.is_some() {
        return Err("--ticks requires --headless".into());
    }
    if bind.is_none() && (token.is_some() || allow_writes || requests.is_some()) {
        return Err("MCP options require --mcp".into());
    }
    let endpoint = bind.map(|bind| NativeMcpConfig {
        bind,
        bearer_token: token
            .or_else(|| env::var("STRATA_MCP_TOKEN").ok())
            .unwrap_or_default(),
    });
    if let Some(endpoint) = &endpoint {
        endpoint.validate().map_err(|e| e.to_string())?;
    }
    let config = AppConfig {
        dev_port,
        mcp: endpoint.map(Into::into),
        ..AppConfig::default()
    };
    config.validate()?;
    let attach = if let Some((bind, token)) = &config.mcp {
        let root = match project {
            Some(root) => root,
            None => env::current_dir().map_err(|e| e.to_string())?,
        };
        let mut session = mcp::Session::new(root);
        session.read_only = !allow_writes;
        let listener = TcpListener::bind(bind).map_err(|e| format!("MCP bind: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        {
            let mut stdout = io::stdout().lock();
            writeln!(stdout, "mcp listening on http://{addr}")
                .and_then(|()| stdout.flush())
                .map_err(|e| e.to_string())?;
        }
        let token = token.clone();
        Some(move || serve(listener, session, &token, requests))
    } else {
        None
    };
    if headless {
        let mut host = HeadlessHostApp::new(&config, Preview::default())?;
        host.run(ticks.unwrap_or(FIXTURE_TICKS));
        println!("previewed {} ticks", host.app.ticks);
        if let Some(attach) = attach {
            attach().map_err(|e| e.to_string())?;
        }
        Ok(())
    } else {
        if let Some(attach) = attach {
            std::thread::spawn(move || {
                if let Err(e) = attach() {
                    eprintln!("MCP listener: {e}");
                }
            });
        }
        strata_app::run_window(config, Preview::default())
    }
}

const MAX_HEADERS: usize = 16 * 1024;

fn read_line(reader: &mut impl BufRead, limit: usize) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    reader
        .take((limit + 1) as u64)
        .read_until(b'\n', &mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "MCP line too long",
        ));
    }
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "incomplete MCP line",
        ));
    }
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn authorized(header: &str, expected: &str) -> bool {
    let Some((scheme, supplied)) = header.trim().split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return false;
    }
    let mut difference = expected.len() ^ supplied.len();
    for (i, byte) in expected.bytes().enumerate() {
        difference |= usize::from(byte ^ supplied.as_bytes().get(i).copied().unwrap_or(0));
        std::hint::black_box(difference);
    }
    difference == 0
}

fn http_reply(stream: &mut TcpStream, status: &str, body: &str) -> io::Result<()> {
    let challenge = if status == "401 Unauthorized" {
        "WWW-Authenticate: Bearer\r\n"
    } else {
        ""
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{challenge}\r\n{body}",
        body.len()
    )
}

fn read_http_body(
    reader: &mut BufReader<TcpStream>,
    token: &str,
) -> io::Result<Result<String, &'static str>> {
    let mut remaining = MAX_HEADERS;
    let mut auth = None;
    let mut length = None;
    loop {
        let Some(line) = read_line(reader, remaining)? else {
            return Ok(Err("400 Bad Request"));
        };
        if line.is_empty() {
            break;
        }
        remaining = remaining.saturating_sub(line.len() + 2);
        let Some((name, value)) = line.split_once(':') else {
            return Ok(Err("400 Bad Request"));
        };
        if name.eq_ignore_ascii_case("Authorization") {
            if auth.replace(value.trim().to_owned()).is_some() {
                return Ok(Err("400 Bad Request"));
            }
        } else if name.eq_ignore_ascii_case("Content-Length") {
            let value = value.trim();
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) || length.is_some() {
                return Ok(Err("400 Bad Request"));
            }
            length = Some(value.parse::<usize>().unwrap_or(usize::MAX));
        } else if name.eq_ignore_ascii_case("Transfer-Encoding") {
            return Ok(Err("400 Bad Request"));
        }
    }
    if !auth.is_some_and(|value| authorized(&value, token)) {
        return Ok(Err("401 Unauthorized"));
    }
    let Some(length) = length else {
        return Ok(Err("411 Length Required"));
    };
    if length > mcp::MAX_REQUEST {
        return Ok(Err("413 Content Too Large"));
    }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes)?;
    Ok(String::from_utf8(bytes).map_err(|_| "400 Bad Request"))
}

fn serve_connection(
    reader: &mut BufReader<TcpStream>,
    session: &mut mcp::Session,
    token: &str,
    remaining: &mut Option<usize>,
) -> io::Result<bool> {
    const UNAUTHORIZED: &str = r#"{"error":"unauthorized"}"#;
    let Some(mut line) = read_line(reader, mcp::MAX_REQUEST + 2)? else {
        return Ok(false);
    };
    if line.ends_with(" HTTP/1.1") {
        if line.len() > MAX_HEADERS || !line.starts_with("POST ") {
            http_reply(reader.get_mut(), "400 Bad Request", "{}")?;
            return Ok(false);
        }
        let body = match read_http_body(reader, token) {
            Ok(Ok(body)) => body,
            Ok(Err(status)) => {
                http_reply(
                    reader.get_mut(),
                    status,
                    if status == "401 Unauthorized" {
                        UNAUTHORIZED
                    } else {
                        "{}"
                    },
                )?;
                return Ok(false);
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                http_reply(reader.get_mut(), "400 Bad Request", "{}")?;
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        let mut replies = mcp::handle_line(session, &body);
        if let Some(count) = remaining {
            *count -= 1;
        }
        let body = if replies.len() == 1 {
            replies.pop().unwrap().to_string()
        } else {
            serde_json::Value::Array(replies).to_string()
        };
        http_reply(reader.get_mut(), "200 OK", &body)?;
        return Ok(false);
    }
    loop {
        let auth = line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("Authorization") && authorized(value, token)
        });
        if !auth {
            writeln!(reader.get_mut(), "{UNAUTHORIZED}")?;
            return Ok(false);
        }
        let mut body = read_line(reader, mcp::MAX_REQUEST + 2)?;
        if body.as_deref() == Some("") {
            body = read_line(reader, mcp::MAX_REQUEST + 2)?;
        }
        let Some(body) = body else {
            return Ok(false);
        };
        if body.len() > mcp::MAX_REQUEST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "MCP request too long",
            ));
        }
        let replies = mcp::handle_line(session, &body);
        if let Some(count) = remaining {
            *count -= 1;
        }
        for reply in replies {
            writeln!(reader.get_mut(), "{reply}")?;
        }
        if *remaining == Some(0) {
            return Ok(true);
        }
        let Some(next) = read_line(reader, mcp::MAX_REQUEST + 2)? else {
            return Ok(true);
        };
        line = next;
    }
}

fn serve(
    listener: TcpListener,
    mut session: mcp::Session,
    token: &str,
    mut remaining: Option<usize>,
) -> io::Result<()> {
    while remaining != Some(0) {
        let (stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let closed = serve_connection(
            &mut BufReader::new(stream),
            &mut session,
            token,
            &mut remaining,
        );
        if matches!(closed, Ok(true)) && remaining.is_none() {
            break;
        }
    }
    Ok(())
}

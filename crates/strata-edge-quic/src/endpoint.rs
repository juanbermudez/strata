use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    ClientConfig, Connection, ConnectionError, Endpoint, Incoming, RecvStream, SendDatagramError,
    SendStream, ServerConfig, TransportConfig, VarInt,
};
use rustls::RootCertStore;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use strata_net::{
    keys::{KeyScheduleError, SessionTicket, TICKET_WIRE_LEN},
    wire_v2::SessionKeys,
};
use tokio::{
    sync::{mpsc, watch, Mutex as TokioMutex, Semaphore},
    task::JoinHandle,
    time::Instant,
};

use crate::{
    h3::{
        decode_h3_datagram, encode_h3_datagram, encode_session_frame, quarter_stream_id,
        read_control_settings_async, read_session_frame_async, H3Settings, CLOSE_ADMISSION_TIMEOUT,
        CLOSE_SETTINGS_MISSING, CLOSE_TICKET_BAD_VERSION, CLOSE_TICKET_EXPIRED,
        CLOSE_TICKET_MALFORMED, CLOSE_TICKET_REJECTED, H3_NO_ERROR,
    },
    DEFAULT_MAX_DATAGRAM_LEN, EdgeQuicError, H3_ALPN,
};

const MAX_SESSION_OPEN_FRAME_LEN: usize = 512;
const SESSION_ACK_PAYLOAD: &[u8] = &[0x00, 0xc8];
const DEFAULT_DATAGRAM_BUF_BYTES: usize = 65_536;
const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_ADMISSION_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAX_PENDING_ADMISSIONS: usize = 256;
const DEFAULT_MAX_TRACKED_TICKETS: usize = 65_536;

#[allow(deprecated)]
fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn build_transport_config(
    max_datagram_len: usize,
    recv_buf: usize,
    send_buf: usize,
) -> Result<Arc<TransportConfig>, EdgeQuicError> {
    if max_datagram_len == 0 || recv_buf == 0 || send_buf == 0 {
        return Err(EdgeQuicError::InvalidFrame);
    }
    let mut transport = TransportConfig::default();
    transport.datagram_receive_buffer_size(Some(recv_buf));
    transport.datagram_send_buffer_size(send_buf);
    let mtu = max_datagram_len.saturating_add(128).clamp(1200, 1452) as u16;
    transport.initial_mtu(mtu);
    let idle = quinn::IdleTimeout::try_from(Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS))
        .map_err(|e| EdgeQuicError::Io(e.to_string()))?;
    transport.max_idle_timeout(Some(idle));
    Ok(Arc::new(transport))
}

fn decode_ticket_payload(payload: &[u8]) -> Result<SessionTicket, KeyScheduleError> {
    if payload.len() == TICKET_WIRE_LEN {
        SessionTicket::decode(payload)
    } else if let Ok(text) = std::str::from_utf8(payload) {
        SessionTicket::decode_hex(text.trim())
    } else {
        Err(KeyScheduleError::Truncated)
    }
}

fn ticket_close_code(err: KeyScheduleError) -> (u32, &'static [u8]) {
    match err {
        KeyScheduleError::Expired => (CLOSE_TICKET_EXPIRED, b"ticket expired"),
        KeyScheduleError::BadVersion => (CLOSE_TICKET_BAD_VERSION, b"bad ticket version"),
        KeyScheduleError::Truncated => (CLOSE_TICKET_MALFORMED, b"malformed ticket"),
        KeyScheduleError::BadMac
        | KeyScheduleError::NonceExhausted
        | KeyScheduleError::EpochRegression => (CLOSE_TICKET_REJECTED, b"ticket rejected"),
    }
}

fn is_ticket_rejection_code(code: u64) -> bool {
    let Ok(code_u32) = u32::try_from(code) else {
        return false;
    };
    matches!(
        code_u32,
        CLOSE_TICKET_REJECTED
            | CLOSE_TICKET_EXPIRED
            | CLOSE_TICKET_BAD_VERSION
            | CLOSE_TICKET_MALFORMED
    )
}

fn map_connection_error(err: ConnectionError) -> EdgeQuicError {
    match err {
        ConnectionError::ApplicationClosed(close)
            if is_ticket_rejection_code(close.error_code.into_inner()) =>
        {
            EdgeQuicError::TicketRejected
        }
        other => EdgeQuicError::Io(other.to_string()),
    }
}

fn map_read_error(conn: &Connection, err: EdgeQuicError) -> EdgeQuicError {
    if let Some(ConnectionError::ApplicationClosed(close)) = conn.close_reason() {
        if is_ticket_rejection_code(close.error_code.into_inner()) {
            return EdgeQuicError::TicketRejected;
        }
    }
    err
}

fn map_send_datagram_error(err: SendDatagramError, frame_len: usize) -> EdgeQuicError {
    match err {
        SendDatagramError::TooLarge => EdgeQuicError::DatagramTooLarge(frame_len),
        SendDatagramError::ConnectionLost(c) => map_connection_error(c),
        other => EdgeQuicError::Io(other.to_string()),
    }
}

async fn send_control_settings(conn: &Connection) -> Result<SendStream, EdgeQuicError> {
    let mut ctrl_send = conn
        .open_uni()
        .await
        .map_err(map_connection_error)?;
    let mut buf = Vec::with_capacity(32);
    H3Settings::webtransport_default().encode_control_stream(&mut buf)?;
    ctrl_send
        .write_all(&buf)
        .await
        .map_err(|e| EdgeQuicError::Io(e.to_string()))?;
    Ok(ctrl_send)
}

async fn recv_and_validate_control_settings(
    conn: &Connection,
) -> Result<RecvStream, EdgeQuicError> {
    let mut ctrl_recv = conn
        .accept_uni()
        .await
        .map_err(map_connection_error)?;
    let settings = read_control_settings_async(&mut ctrl_recv).await?;
    settings.validate_webtransport()?;
    Ok(ctrl_recv)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TicketReplayKey {
    room_id: u64,
    seat_id: u16,
    conn_id: u32,
    salt: [u8; 16],
}

impl TicketReplayKey {
    fn from_ticket(ticket: &SessionTicket) -> Self {
        Self {
            room_id: ticket.room_id,
            seat_id: ticket.seat_id,
            conn_id: ticket.conn_id,
            salt: ticket.salt,
        }
    }
}

struct TicketReplayGuard {
    entries: BTreeMap<TicketReplayKey, u64>,
    by_expiry: BTreeSet<(u64, TicketReplayKey)>,
    max_entries: usize,
}

impl TicketReplayGuard {
    fn new(max_entries: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            by_expiry: BTreeSet::new(),
            max_entries: max_entries.max(1),
        }
    }

    fn prune(&mut self, now_s: u64) {
        while let Some(&(expires_at_s, key)) = self.by_expiry.first() {
            if expires_at_s > now_s {
                break;
            }
            self.by_expiry.pop_first();
            self.entries.remove(&key);
        }
    }

    fn check_and_insert(&mut self, ticket: &SessionTicket, now_s: u64) -> bool {
        self.prune(now_s);
        let key = TicketReplayKey::from_ticket(ticket);
        if self.entries.contains_key(&key) {
            return false;
        }
        while self.entries.len() >= self.max_entries {
            if let Some((_, oldest_key)) = self.by_expiry.pop_first() {
                self.entries.remove(&oldest_key);
            } else {
                break;
            }
        }
        self.entries.insert(key, ticket.expires_at_s);
        self.by_expiry.insert((ticket.expires_at_s, key));
        true
    }
}

struct AdmissionContext {
    config: EdgeQuicConfig,
    replay_guard: StdMutex<TicketReplayGuard>,
}

async fn admit_connection_inner(
    ctx: &AdmissionContext,
    conn: Connection,
    now_s: u64,
) -> Result<EdgeQuicSession, EdgeQuicError> {
    if conn.max_datagram_size().is_none() {
        conn.close(VarInt::from_u32(CLOSE_SETTINGS_MISSING), b"datagrams disabled");
        return Err(EdgeQuicError::InvalidFrame);
    }

    let ctrl_send = match send_control_settings(&conn).await {
        Ok(stream) => stream,
        Err(err) => {
            conn.close(
                VarInt::from_u32(CLOSE_SETTINGS_MISSING),
                b"control stream failed",
            );
            return Err(err);
        }
    };
    let ctrl_recv = match recv_and_validate_control_settings(&conn).await {
        Ok(stream) => stream,
        Err(err) => {
            conn.close(
                VarInt::from_u32(CLOSE_SETTINGS_MISSING),
                b"missing webtransport settings",
            );
            return Err(err);
        }
    };

    let (mut session_send, mut session_recv) = match conn.accept_bi().await {
        Ok(streams) => streams,
        Err(err) => {
            conn.close(
                VarInt::from_u32(CLOSE_TICKET_MALFORMED),
                b"missing session stream",
            );
            return Err(map_connection_error(err));
        }
    };
    let qsid = match quarter_stream_id(u64::from(session_send.id())) {
        Ok(id) => id,
        Err(err) => {
            conn.close(
                VarInt::from_u32(CLOSE_TICKET_MALFORMED),
                b"invalid session stream id",
            );
            return Err(err);
        }
    };

    let ticket_bytes =
        match read_session_frame_async(&mut session_recv, MAX_SESSION_OPEN_FRAME_LEN).await {
            Ok(bytes) => bytes,
            Err(err) => {
                conn.close(
                    VarInt::from_u32(CLOSE_TICKET_MALFORMED),
                    b"invalid session open frame",
                );
                return Err(err);
            }
        };

    let ticket = match decode_ticket_payload(&ticket_bytes) {
        Ok(t) => t,
        Err(err) => {
            let (code, reason) = ticket_close_code(err);
            conn.close(VarInt::from_u32(code), reason);
            return Err(EdgeQuicError::TicketRejected);
        }
    };

    if let Err(err) = ticket.verify(&ctx.config.issuer_secret, now_s) {
        let (code, reason) = ticket_close_code(err);
        conn.close(VarInt::from_u32(code), reason);
        return Err(EdgeQuicError::TicketRejected);
    }

    let admitted = {
        let mut guard = ctx
            .replay_guard
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.check_and_insert(&ticket, now_s)
    };
    if !admitted {
        conn.close(VarInt::from_u32(CLOSE_TICKET_REJECTED), b"duplicate ticket");
        return Err(EdgeQuicError::TicketRejected);
    }

    let keys = ticket.derive_session_keys(
        &ctx.config.issuer_secret,
        ctx.config.server_restart_epoch,
    );

    let mut ack = Vec::with_capacity(8);
    encode_session_frame(SESSION_ACK_PAYLOAD, &mut ack)?;
    if let Err(err) = session_send.write_all(&ack).await {
        conn.close(VarInt::from_u32(H3_NO_ERROR), b"session ack failed");
        return Err(EdgeQuicError::Io(err.to_string()));
    }

    Ok(EdgeQuicSession {
        conn,
        ticket,
        keys,
        qsid,
        max_datagram_len: ctx.config.max_datagram_len,
        _ctrl_send: ctrl_send,
        _ctrl_recv: ctrl_recv,
        _session_send: session_send,
        _session_recv: session_recv,
    })
}

async fn admit_connection_with_timeout(
    ctx: &AdmissionContext,
    conn: Connection,
    now_s: u64,
) -> Result<EdgeQuicSession, EdgeQuicError> {
    let close_handle = conn.clone();
    match tokio::time::timeout(
        ctx.config.admission_timeout,
        admit_connection_inner(ctx, conn, now_s),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            close_handle.close(
                VarInt::from_u32(CLOSE_ADMISSION_TIMEOUT),
                b"admission timeout",
            );
            Err(EdgeQuicError::Io(String::from("admission timeout")))
        }
    }
}

async fn admit_incoming_with_timeout(
    ctx: &AdmissionContext,
    incoming: Incoming,
    now_s: u64,
) -> Result<EdgeQuicSession, EdgeQuicError> {
    let deadline = Instant::now() + ctx.config.admission_timeout;
    let conn = match tokio::time::timeout_at(deadline, incoming).await {
        Ok(Ok(conn)) => conn,
        Ok(Err(err)) => return Err(map_connection_error(err)),
        Err(_) => return Err(EdgeQuicError::Io(String::from("admission timeout"))),
    };
    let close_handle = conn.clone();
    match tokio::time::timeout_at(deadline, admit_connection_inner(ctx, conn, now_s)).await {
        Ok(result) => result,
        Err(_) => {
            close_handle.close(
                VarInt::from_u32(CLOSE_ADMISSION_TIMEOUT),
                b"admission timeout",
            );
            Err(EdgeQuicError::Io(String::from("admission timeout")))
        }
    }
}

#[derive(Clone)]
pub struct EdgeQuicConfig {
    pub bind_addr: SocketAddr,
    pub issuer_secret: [u8; 32],
    pub server_restart_epoch: u32,
    pub max_datagram_len: usize,
    pub datagram_receive_buffer_size: usize,
    pub datagram_send_buffer_size: usize,
    pub admission_timeout: Duration,
    pub max_pending_admissions: usize,
    pub max_tracked_tickets: usize,
    pub tls_cert_der: Vec<u8>,
    pub tls_key_der: Vec<u8>,
}

impl fmt::Debug for EdgeQuicConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EdgeQuicConfig")
            .field("bind_addr", &self.bind_addr)
            .field("issuer_secret", &"<redacted>")
            .field("server_restart_epoch", &self.server_restart_epoch)
            .field("max_datagram_len", &self.max_datagram_len)
            .field(
                "datagram_receive_buffer_size",
                &self.datagram_receive_buffer_size,
            )
            .field("datagram_send_buffer_size", &self.datagram_send_buffer_size)
            .field("admission_timeout", &self.admission_timeout)
            .field("max_pending_admissions", &self.max_pending_admissions)
            .field("max_tracked_tickets", &self.max_tracked_tickets)
            .field("tls_cert_der_len", &self.tls_cert_der.len())
            .field("tls_key_der", &"<redacted>")
            .finish()
    }
}

impl EdgeQuicConfig {
    pub fn new(
        bind_addr: SocketAddr,
        issuer_secret: [u8; 32],
        tls_cert_der: Vec<u8>,
        tls_key_der: Vec<u8>,
    ) -> Self {
        Self {
            bind_addr,
            issuer_secret,
            server_restart_epoch: 1,
            max_datagram_len: DEFAULT_MAX_DATAGRAM_LEN,
            datagram_receive_buffer_size: DEFAULT_DATAGRAM_BUF_BYTES,
            datagram_send_buffer_size: DEFAULT_DATAGRAM_BUF_BYTES,
            admission_timeout: DEFAULT_ADMISSION_TIMEOUT,
            max_pending_admissions: DEFAULT_MAX_PENDING_ADMISSIONS,
            max_tracked_tickets: DEFAULT_MAX_TRACKED_TICKETS,
            tls_cert_der,
            tls_key_der,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EdgeQuicClientConfig {
    pub server_name: String,
    pub trusted_root_der: Vec<u8>,
    pub max_datagram_len: usize,
    pub datagram_receive_buffer_size: usize,
    pub datagram_send_buffer_size: usize,
}

impl EdgeQuicClientConfig {
    pub fn with_pinned_cert(server_name: impl Into<String>, trusted_root_der: Vec<u8>) -> Self {
        Self {
            server_name: server_name.into(),
            trusted_root_der,
            max_datagram_len: DEFAULT_MAX_DATAGRAM_LEN,
            datagram_receive_buffer_size: DEFAULT_DATAGRAM_BUF_BYTES,
            datagram_send_buffer_size: DEFAULT_DATAGRAM_BUF_BYTES,
        }
    }
}

pub struct EdgeQuicSession {
    conn: Connection,
    ticket: SessionTicket,
    keys: SessionKeys,
    qsid: u64,
    max_datagram_len: usize,
    _ctrl_send: SendStream,
    _ctrl_recv: RecvStream,
    _session_send: SendStream,
    _session_recv: RecvStream,
}

impl EdgeQuicSession {
    pub fn ticket(&self) -> &SessionTicket {
        &self.ticket
    }

    pub fn session_keys(&self) -> &SessionKeys {
        &self.keys
    }

    pub fn quarter_stream_id(&self) -> u64 {
        self.qsid
    }

    pub fn remote_addr(&self) -> SocketAddr {
        self.conn.remote_address()
    }

    pub fn max_datagram_len(&self) -> usize {
        self.max_datagram_len
    }

    pub fn send_datagram(&self, payload: &[u8]) -> Result<(), EdgeQuicError> {
        let mut framed = Vec::new();
        let total = encode_h3_datagram(self.qsid, payload, self.max_datagram_len, &mut framed)?;
        self.conn
            .send_datagram(framed.into())
            .map_err(|e| map_send_datagram_error(e, total))
    }

    pub async fn recv_datagram(&self) -> Result<Vec<u8>, EdgeQuicError> {
        let raw = self
            .conn
            .read_datagram()
            .await
            .map_err(map_connection_error)?;
        let (qsid, payload) = decode_h3_datagram(&raw, self.max_datagram_len)?;
        if qsid != self.qsid {
            return Err(EdgeQuicError::InvalidFrame);
        }
        Ok(payload.to_vec())
    }

    pub fn close(&self, code: u32, reason: &[u8]) {
        self.conn.close(VarInt::from_u32(code), reason);
    }
}

pub struct EdgeQuicServer {
    endpoint: Endpoint,
    context: Arc<AdmissionContext>,
    admission_tx: mpsc::Sender<Result<EdgeQuicSession, EdgeQuicError>>,
    admission_rx: TokioMutex<mpsc::Receiver<Result<EdgeQuicSession, EdgeQuicError>>>,
    admission_permits: Arc<Semaphore>,
    shutdown_tx: watch::Sender<bool>,
    pending_tasks: StdMutex<Vec<JoinHandle<()>>>,
}

impl EdgeQuicServer {
    pub fn bind(config: EdgeQuicConfig) -> Result<Self, EdgeQuicError> {
        if config.admission_timeout.is_zero()
            || config.max_pending_admissions == 0
            || config.max_tracked_tickets == 0
        {
            return Err(EdgeQuicError::InvalidFrame);
        }
        let provider = crypto_provider();
        let cert = CertificateDer::from(config.tls_cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(config.tls_key_der.clone()));

        let mut tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?;
        tls.alpn_protocols = vec![H3_ALPN.to_vec()];

        let quic_tls = QuicServerConfig::try_from(tls)
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?;
        let mut server_config = ServerConfig::with_crypto(Arc::new(quic_tls));
        server_config.transport_config(build_transport_config(
            config.max_datagram_len,
            config.datagram_receive_buffer_size,
            config.datagram_send_buffer_size,
        )?);

        let endpoint = Endpoint::server(server_config, config.bind_addr)
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?;
        let max_pending = config.max_pending_admissions;
        let max_tracked = config.max_tracked_tickets;
        let (admission_tx, admission_rx) = mpsc::channel(max_pending.max(16));
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let context = Arc::new(AdmissionContext {
            config,
            replay_guard: StdMutex::new(TicketReplayGuard::new(max_tracked)),
        });
        Ok(Self {
            endpoint,
            context,
            admission_tx,
            admission_rx: TokioMutex::new(admission_rx),
            admission_permits: Arc::new(Semaphore::new(max_pending)),
            shutdown_tx,
            pending_tasks: StdMutex::new(Vec::new()),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, EdgeQuicError> {
        self.endpoint
            .local_addr()
            .map_err(|e| EdgeQuicError::Io(e.to_string()))
    }

    pub fn config(&self) -> &EdgeQuicConfig {
        &self.context.config
    }

    pub async fn accept_incoming(&self) -> Result<Incoming, EdgeQuicError> {
        self.endpoint
            .accept()
            .await
            .ok_or_else(|| EdgeQuicError::Io(String::from("endpoint closed")))
    }

    pub async fn admit_connection(
        &self,
        conn: Connection,
        now_s: u64,
    ) -> Result<EdgeQuicSession, EdgeQuicError> {
        admit_connection_with_timeout(&self.context, conn, now_s).await
    }

    pub async fn admit_incoming(
        &self,
        incoming: Incoming,
        now_s: u64,
    ) -> Result<EdgeQuicSession, EdgeQuicError> {
        admit_incoming_with_timeout(&self.context, incoming, now_s).await
    }

    pub async fn accept_session(&self) -> Result<EdgeQuicSession, EdgeQuicError> {
        self.accept_session_with_clock(None).await
    }

    pub async fn accept_session_at(&self, now_s: u64) -> Result<EdgeQuicSession, EdgeQuicError> {
        self.accept_session_with_clock(Some(now_s)).await
    }

    async fn accept_session_with_clock(
        &self,
        fixed_now_s: Option<u64>,
    ) -> Result<EdgeQuicSession, EdgeQuicError> {
        let mut rx = self.admission_rx.lock().await;
        loop {
            if let Ok(result) = rx.try_recv() {
                return result;
            }
            tokio::select! {
                biased;
                maybe_res = rx.recv() => {
                    return match maybe_res {
                        Some(res) => res,
                        None => Err(EdgeQuicError::Io(String::from("endpoint closed"))),
                    };
                }
                maybe_incoming = self.endpoint.accept() => {
                    match maybe_incoming {
                        Some(incoming) => {
                            self.spawn_admission(incoming, fixed_now_s);
                        }
                        None => {
                            return Err(EdgeQuicError::Io(String::from("endpoint closed")));
                        }
                    }
                }
            }
        }
    }

    fn spawn_admission(&self, incoming: Incoming, fixed_now_s: Option<u64>) {
        let Ok(permit) = self.admission_permits.clone().try_acquire_owned() else {
            incoming.refuse();
            return;
        };
        let ctx = Arc::clone(&self.context);
        let tx = self.admission_tx.clone();
        let mut shutdown_rx = self.shutdown_tx.subscribe();

        let handle = tokio::spawn(async move {
            let _permit = permit;
            if *shutdown_rx.borrow() {
                incoming.refuse();
                return;
            }
            let now_s = fixed_now_s.unwrap_or_else(now_unix_s);
            let deadline = Instant::now() + ctx.config.admission_timeout;

            let conn = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => {
                    return;
                }
                res = tokio::time::timeout_at(deadline, incoming) => {
                    match res {
                        Ok(Ok(conn)) => conn,
                        Ok(Err(_)) | Err(_) => return,
                    }
                }
            };

            let close_handle = conn.clone();
            let result = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => {
                    close_handle.close(VarInt::from_u32(H3_NO_ERROR), b"shutdown");
                    return;
                }
                res = tokio::time::timeout_at(deadline, admit_connection_inner(&ctx, conn, now_s)) => {
                    match res {
                        Ok(inner_res) => inner_res,
                        Err(_) => {
                            close_handle.close(
                                VarInt::from_u32(CLOSE_ADMISSION_TIMEOUT),
                                b"admission timeout",
                            );
                            return;
                        }
                    }
                }
            };

            match result {
                Ok(session) => {
                    let session_conn = session.conn.clone();
                    tokio::select! {
                        biased;
                        _ = shutdown_rx.changed() => {
                            session_conn.close(VarInt::from_u32(H3_NO_ERROR), b"shutdown");
                        }
                        send_res = tx.send(Ok(session)) => {
                            if let Err(mpsc::error::SendError(Ok(unsent))) = send_res {
                                unsent.close(H3_NO_ERROR, b"shutdown");
                            }
                        }
                    }
                }
                Err(EdgeQuicError::TicketRejected) => {
                    tokio::select! {
                        biased;
                        _ = shutdown_rx.changed() => {}
                        _ = tx.send(Err(EdgeQuicError::TicketRejected)) => {}
                    }
                }
                Err(_) => {}
            }
        });

        let mut tasks = self
            .pending_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tasks.retain(|h| !h.is_finished());
        tasks.push(handle);
    }

    pub async fn close(self) {
        let _ = self.shutdown_tx.send(true);
        self.endpoint
            .close(VarInt::from_u32(H3_NO_ERROR), b"shutdown");
        let tasks = {
            let mut guard = self
                .pending_tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *guard)
        };
        for handle in tasks {
            let _ = handle.await;
        }
        {
            let mut rx = self.admission_rx.lock().await;
            while let Ok(item) = rx.try_recv() {
                if let Ok(session) = item {
                    session.close(H3_NO_ERROR, b"shutdown");
                }
            }
        }
        self.endpoint.wait_idle().await;
    }
}

impl Drop for EdgeQuicServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        let tasks = {
            let mut guard = self
                .pending_tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *guard)
        };
        for handle in tasks {
            handle.abort();
        }
        self.endpoint
            .close(VarInt::from_u32(H3_NO_ERROR), b"shutdown");
    }
}

pub struct EdgeQuicClient {
    endpoint: Endpoint,
    conn: Connection,
    qsid: u64,
    max_datagram_len: usize,
    _ctrl_send: SendStream,
    _ctrl_recv: RecvStream,
    _session_send: SendStream,
    _session_recv: RecvStream,
}

impl EdgeQuicClient {
    pub async fn connect(
        server_addr: SocketAddr,
        config: EdgeQuicClientConfig,
        ticket: &SessionTicket,
    ) -> Result<Self, EdgeQuicError> {
        let raw = ticket.encode();
        Self::connect_with_raw_ticket(server_addr, config, &raw).await
    }

    pub async fn connect_hex(
        server_addr: SocketAddr,
        config: EdgeQuicClientConfig,
        ticket: &SessionTicket,
    ) -> Result<Self, EdgeQuicError> {
        let hex = ticket.encode_hex();
        Self::connect_with_raw_ticket(server_addr, config, hex.as_bytes()).await
    }

    pub async fn connect_with_raw_ticket(
        server_addr: SocketAddr,
        config: EdgeQuicClientConfig,
        ticket_bytes: &[u8],
    ) -> Result<Self, EdgeQuicError> {
        let provider = crypto_provider();
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(config.trusted_root_der.clone()))
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?;

        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![H3_ALPN.to_vec()];

        let quic_tls = QuicClientConfig::try_from(tls)
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?;
        let mut client_cfg = ClientConfig::new(Arc::new(quic_tls));
        client_cfg.transport_config(build_transport_config(
            config.max_datagram_len,
            config.datagram_receive_buffer_size,
            config.datagram_send_buffer_size,
        )?);

        let bind_addr = match server_addr.ip() {
            IpAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            IpAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
        };
        let mut endpoint =
            Endpoint::client(bind_addr).map_err(|e| EdgeQuicError::Io(e.to_string()))?;
        endpoint.set_default_client_config(client_cfg);

        let conn = match endpoint
            .connect(server_addr, &config.server_name)
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?
            .await
            .map_err(map_connection_error)
        {
            Ok(conn) => conn,
            Err(err) => {
                endpoint.close(VarInt::from_u32(H3_NO_ERROR), b"connect failed");
                endpoint.wait_idle().await;
                return Err(err);
            }
        };

        let handshake = async {
            if conn.max_datagram_size().is_none() {
                return Err(EdgeQuicError::InvalidFrame);
            }
            let ctrl_send = send_control_settings(&conn).await?;
            let ctrl_recv = recv_and_validate_control_settings(&conn).await?;

            let (mut session_send, mut session_recv) =
                conn.open_bi().await.map_err(map_connection_error)?;
            let qsid = quarter_stream_id(u64::from(session_send.id()))?;

            let mut req = Vec::with_capacity(ticket_bytes.len() + 8);
            encode_session_frame(ticket_bytes, &mut req)?;
            session_send
                .write_all(&req)
                .await
                .map_err(|e| map_read_error(&conn, EdgeQuicError::Io(e.to_string())))?;

            let ack = match read_session_frame_async(&mut session_recv, 64).await {
                Ok(ack) => ack,
                Err(err) => return Err(map_read_error(&conn, err)),
            };
            if ack != SESSION_ACK_PAYLOAD {
                return Err(EdgeQuicError::InvalidFrame);
            }

            Ok((qsid, ctrl_send, ctrl_recv, session_send, session_recv))
        }
        .await;

        match handshake {
            Ok((qsid, ctrl_send, ctrl_recv, session_send, session_recv)) => Ok(Self {
                endpoint,
                conn,
                qsid,
                max_datagram_len: config.max_datagram_len,
                _ctrl_send: ctrl_send,
                _ctrl_recv: ctrl_recv,
                _session_send: session_send,
                _session_recv: session_recv,
            }),
            Err(err) => {
                conn.close(VarInt::from_u32(H3_NO_ERROR), b"handshake failed");
                endpoint.close(VarInt::from_u32(H3_NO_ERROR), b"handshake failed");
                endpoint.wait_idle().await;
                Err(err)
            }
        }
    }

    pub fn quarter_stream_id(&self) -> u64 {
        self.qsid
    }

    pub fn max_datagram_len(&self) -> usize {
        self.max_datagram_len
    }

    pub fn send_datagram(&self, payload: &[u8]) -> Result<(), EdgeQuicError> {
        let mut framed = Vec::new();
        let total = encode_h3_datagram(self.qsid, payload, self.max_datagram_len, &mut framed)?;
        self.conn
            .send_datagram(framed.into())
            .map_err(|e| map_send_datagram_error(e, total))
    }

    pub async fn recv_datagram(&self) -> Result<Vec<u8>, EdgeQuicError> {
        let raw = self
            .conn
            .read_datagram()
            .await
            .map_err(map_connection_error)?;
        let (qsid, payload) = decode_h3_datagram(&raw, self.max_datagram_len)?;
        if qsid != self.qsid {
            return Err(EdgeQuicError::InvalidFrame);
        }
        Ok(payload.to_vec())
    }

    pub async fn close(self) {
        self.conn
            .close(VarInt::from_u32(H3_NO_ERROR), b"client close");
        self.endpoint
            .close(VarInt::from_u32(H3_NO_ERROR), b"client close");
        self.endpoint.wait_idle().await;
    }
}

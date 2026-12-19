use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    ClientConfig, Connection, ConnectionError, Endpoint, RecvStream, SendDatagramError, SendStream,
    ServerConfig, TransportConfig, VarInt,
};
use rustls::RootCertStore;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use strata_net::{
    keys::{KeyScheduleError, SessionTicket, TICKET_WIRE_LEN},
    wire_v2::SessionKeys,
};

use crate::{
    h3::{
        decode_h3_datagram, encode_h3_datagram, encode_session_frame, quarter_stream_id,
        read_control_settings_async, read_session_frame_async, H3Settings, CLOSE_SETTINGS_MISSING,
        CLOSE_TICKET_BAD_VERSION, CLOSE_TICKET_EXPIRED, CLOSE_TICKET_MALFORMED,
        CLOSE_TICKET_REJECTED, H3_NO_ERROR,
    },
    DEFAULT_MAX_DATAGRAM_LEN, EdgeQuicError, H3_ALPN,
};

const MAX_SESSION_OPEN_FRAME_LEN: usize = 512;
const SESSION_ACK_PAYLOAD: &[u8] = &[0x00, 0xc8];
const DEFAULT_DATAGRAM_BUF_BYTES: usize = 65_536;
const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 30;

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
    matches!(
        code as u32,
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

#[derive(Clone, Debug)]
pub struct EdgeQuicConfig {
    pub bind_addr: SocketAddr,
    pub issuer_secret: [u8; 32],
    pub server_restart_epoch: u32,
    pub max_datagram_len: usize,
    pub datagram_receive_buffer_size: usize,
    pub datagram_send_buffer_size: usize,
    pub tls_cert_der: Vec<u8>,
    pub tls_key_der: Vec<u8>,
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
    config: EdgeQuicConfig,
}

impl EdgeQuicServer {
    pub fn bind(config: EdgeQuicConfig) -> Result<Self, EdgeQuicError> {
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
        Ok(Self { endpoint, config })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, EdgeQuicError> {
        self.endpoint
            .local_addr()
            .map_err(|e| EdgeQuicError::Io(e.to_string()))
    }

    pub fn config(&self) -> &EdgeQuicConfig {
        &self.config
    }

    pub async fn accept_session(&self) -> Result<EdgeQuicSession, EdgeQuicError> {
        self.accept_session_at(now_unix_s()).await
    }

    pub async fn accept_session_at(&self, now_s: u64) -> Result<EdgeQuicSession, EdgeQuicError> {
        let incoming = self
            .endpoint
            .accept()
            .await
            .ok_or_else(|| EdgeQuicError::Io(String::from("endpoint closed")))?;
        let conn = incoming
            .await
            .map_err(map_connection_error)?;

        if conn.max_datagram_size().is_none() {
            conn.close(VarInt::from_u32(CLOSE_SETTINGS_MISSING), b"datagrams disabled");
            return Err(EdgeQuicError::InvalidFrame);
        }

        let ctrl_send = send_control_settings(&conn).await?;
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

        let (mut session_send, mut session_recv) = conn
            .accept_bi()
            .await
            .map_err(map_connection_error)?;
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

        let ticket_bytes = match read_session_frame_async(&mut session_recv, MAX_SESSION_OPEN_FRAME_LEN).await {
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

        if let Err(err) = ticket.verify(&self.config.issuer_secret, now_s) {
            let (code, reason) = ticket_close_code(err);
            conn.close(VarInt::from_u32(code), reason);
            return Err(EdgeQuicError::TicketRejected);
        }

        let keys = ticket.derive_session_keys(
            &self.config.issuer_secret,
            self.config.server_restart_epoch,
        );

        let mut ack = Vec::with_capacity(8);
        encode_session_frame(SESSION_ACK_PAYLOAD, &mut ack)?;
        session_send
            .write_all(&ack)
            .await
            .map_err(|e| EdgeQuicError::Io(e.to_string()))?;

        Ok(EdgeQuicSession {
            conn,
            ticket,
            keys,
            qsid,
            max_datagram_len: self.config.max_datagram_len,
            _ctrl_send: ctrl_send,
            _ctrl_recv: ctrl_recv,
            _session_send: session_send,
            _session_recv: session_recv,
        })
    }

    pub async fn close(self) {
        self.endpoint
            .close(VarInt::from_u32(H3_NO_ERROR), b"shutdown");
        self.endpoint.wait_idle().await;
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

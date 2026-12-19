mod common;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use quinn::{
    crypto::rustls::QuicClientConfig, ClientConfig, Connection, ConnectionError, Endpoint,
    TransportConfig, VarInt,
};
use rustls::RootCertStore;
use rustls_pki_types::CertificateDer;
use strata_edge_quic::{
    capsule_to_h3_datagram, decode_h3_datagram, decode_varint, encode_h3_datagram, encode_varint,
    h3::{H3Settings, CLOSE_ADMISSION_TIMEOUT, H3_FRAME_SETTINGS, H3_NO_ERROR, MAX_VARINT},
    h3_datagram_to_capsule, quarter_stream_id, unwrap_datagram_capsule, varint_len,
    wrap_datagram_capsule, EdgeQuicClient, EdgeQuicClientConfig, EdgeQuicConfig, EdgeQuicError,
    EdgeQuicServer, DEFAULT_MAX_DATAGRAM_LEN, H3_ALPN, SETTINGS_ENABLE_WEBTRANSPORT,
    SETTINGS_H3_DATAGRAM,
};
use strata_net::{
    keys::{hmac_sha256, KeyScheduleError, SessionTicket, TICKET_BODY_LEN},
    wire_v2::{
        open_v2_datagram, seal_v2_datagram, NonceDirection, PacketNumberWindow, V2PacketKind,
    },
};
use strata_server::gateway::WebTransportCapsule;

use common::{TEST_CERT_DER, TEST_KEY_PKCS8_DER};

const ISSUER_SECRET: [u8; 32] = [0x42u8; 32];
const SERVER_EPOCH: u32 = 7;
const NOW_S: u64 = 1_750_000_000;

fn test_server_config() -> EdgeQuicConfig {
    let mut cfg = EdgeQuicConfig::new(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        ISSUER_SECRET,
        TEST_CERT_DER.to_vec(),
        TEST_KEY_PKCS8_DER.to_vec(),
    );
    cfg.server_restart_epoch = SERVER_EPOCH;
    cfg
}

fn test_client_config() -> EdgeQuicClientConfig {
    EdgeQuicClientConfig::with_pinned_cert("localhost", TEST_CERT_DER.to_vec())
}

fn valid_ticket(conn_id: u32) -> SessionTicket {
    SessionTicket::issue(
        &ISSUER_SECRET,
        99,
        4,
        conn_id,
        NOW_S - 60,
        NOW_S + 3600,
        SERVER_EPOCH,
        [0x19u8; 16],
        0x01,
    )
}

#[test]
fn varint_boundaries_and_errors() {
    let cases: &[(u64, usize)] = &[
        (0, 1),
        (63, 1),
        (64, 2),
        (16_383, 2),
        (16_384, 4),
        (1_073_741_823, 4),
        (1_073_741_824, 8),
        (MAX_VARINT, 8),
    ];
    for &(value, expected_len) in cases {
        assert_eq!(varint_len(value).unwrap(), expected_len);
        let mut buf = Vec::new();
        let written = encode_varint(value, &mut buf).unwrap();
        assert_eq!(written, expected_len);
        assert_eq!(buf.len(), expected_len);
        let (decoded, consumed) = decode_varint(&buf).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(consumed, expected_len);
    }

    let mut overflow = Vec::new();
    assert_eq!(
        encode_varint(MAX_VARINT + 1, &mut overflow),
        Err(EdgeQuicError::InvalidFrame)
    );
    assert_eq!(decode_varint(&[]), Err(EdgeQuicError::InvalidFrame));
    assert_eq!(decode_varint(&[0x40]), Err(EdgeQuicError::InvalidFrame));
    assert_eq!(
        decode_varint(&[0x80, 0x00, 0x01]),
        Err(EdgeQuicError::InvalidFrame)
    );
    assert_eq!(
        decode_varint(&[0xC0, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06]),
        Err(EdgeQuicError::InvalidFrame)
    );
}

#[test]
fn h3_settings_boundaries_and_validation() {
    let mut settings = H3Settings::webtransport_default();
    settings.extra.push((0x01, 4096));
    settings.validate_webtransport().unwrap();

    let mut frame = Vec::new();
    let written = settings.encode_frame(&mut frame).unwrap();
    let (decoded, consumed) = H3Settings::decode_frame(&frame).unwrap();
    assert_eq!(consumed, written);
    assert_eq!(decoded, settings);

    let mut ctrl = Vec::new();
    let ctrl_written = settings.encode_control_stream(&mut ctrl).unwrap();
    let (ctrl_decoded, ctrl_consumed) = H3Settings::decode_control_stream(&ctrl).unwrap();
    assert_eq!(ctrl_consumed, ctrl_written);
    assert_eq!(ctrl_decoded, settings);

    let no_datagram = H3Settings {
        h3_datagram: false,
        enable_webtransport: true,
        extra: Vec::new(),
    };
    assert_eq!(
        no_datagram.validate_webtransport(),
        Err(EdgeQuicError::InvalidFrame)
    );

    let no_wt = H3Settings {
        h3_datagram: true,
        enable_webtransport: false,
        extra: Vec::new(),
    };
    assert_eq!(
        no_wt.validate_webtransport(),
        Err(EdgeQuicError::InvalidFrame)
    );

    let mut dup_payload = Vec::new();
    encode_varint(SETTINGS_H3_DATAGRAM, &mut dup_payload).unwrap();
    encode_varint(1, &mut dup_payload).unwrap();
    encode_varint(SETTINGS_H3_DATAGRAM, &mut dup_payload).unwrap();
    encode_varint(1, &mut dup_payload).unwrap();
    let mut dup_frame = Vec::new();
    encode_varint(H3_FRAME_SETTINGS, &mut dup_frame).unwrap();
    encode_varint(dup_payload.len() as u64, &mut dup_frame).unwrap();
    dup_frame.extend_from_slice(&dup_payload);
    assert_eq!(
        H3Settings::decode_frame(&dup_frame),
        Err(EdgeQuicError::InvalidFrame)
    );

    let mut bad_bool_payload = Vec::new();
    encode_varint(SETTINGS_ENABLE_WEBTRANSPORT, &mut bad_bool_payload).unwrap();
    encode_varint(2, &mut bad_bool_payload).unwrap();
    let mut bad_bool_frame = Vec::new();
    encode_varint(H3_FRAME_SETTINGS, &mut bad_bool_frame).unwrap();
    encode_varint(bad_bool_payload.len() as u64, &mut bad_bool_frame).unwrap();
    bad_bool_frame.extend_from_slice(&bad_bool_payload);
    assert_eq!(
        H3Settings::decode_frame(&bad_bool_frame),
        Err(EdgeQuicError::InvalidFrame)
    );

    assert_eq!(
        H3Settings::decode_frame(&frame[..frame.len() - 1]),
        Err(EdgeQuicError::InvalidFrame)
    );
    assert_eq!(quarter_stream_id(0), Ok(0));
    assert_eq!(quarter_stream_id(8), Ok(2));
    assert_eq!(quarter_stream_id(2), Err(EdgeQuicError::InvalidFrame));
}

#[test]
fn capsule_and_h3_datagram_interop_round_trip() {
    let ticket = valid_ticket(301);
    let keys = ticket.derive_session_keys(&ISSUER_SECRET, SERVER_EPOCH);

    let mut sealed = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        ticket.conn_id,
        11,
        NonceDirection::ClientToServer,
        &keys.c2s,
        b"capsule-interop-payload",
        &mut sealed,
    )
    .unwrap();

    let mut capsule_buf = Vec::new();
    let cap_len = wrap_datagram_capsule(&sealed, DEFAULT_MAX_DATAGRAM_LEN, &mut capsule_buf).unwrap();
    assert_eq!(cap_len, capsule_buf.len());

    let (direct_cap, consumed) = WebTransportCapsule::decode(&capsule_buf, DEFAULT_MAX_DATAGRAM_LEN)
        .unwrap()
        .unwrap();
    assert_eq!(consumed, cap_len);
    assert_eq!(direct_cap, WebTransportCapsule::Datagram(&sealed));

    let mut h3_buf = Vec::new();
    let (h3_len, cap_consumed) =
        capsule_to_h3_datagram(0, &capsule_buf, DEFAULT_MAX_DATAGRAM_LEN, &mut h3_buf).unwrap();
    assert_eq!(cap_consumed, cap_len);
    assert_eq!(h3_len, 1 + sealed.len());

    let mut roundtrip_cap = Vec::new();
    let (qsid, out_cap_len) =
        h3_datagram_to_capsule(&h3_buf, DEFAULT_MAX_DATAGRAM_LEN, &mut roundtrip_cap).unwrap();
    assert_eq!(qsid, 0);
    assert_eq!(out_cap_len, cap_len);

    let (unwrapped, unwrap_consumed) =
        unwrap_datagram_capsule(&roundtrip_cap, DEFAULT_MAX_DATAGRAM_LEN).unwrap();
    assert_eq!(unwrap_consumed, out_cap_len);
    assert_eq!(unwrapped, sealed.as_slice());

    let mut win = PacketNumberWindow::new();
    let mut opened = Vec::new();
    let hdr = open_v2_datagram(
        unwrapped,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &mut win,
        &mut opened,
    )
    .unwrap();
    assert_eq!(hdr.conn_id, ticket.conn_id);
    assert_eq!(hdr.pn, 11);
    assert_eq!(opened, b"capsule-interop-payload");

    let mut too_big = Vec::new();
    let oversized = vec![0xABu8; DEFAULT_MAX_DATAGRAM_LEN];
    assert_eq!(
        encode_h3_datagram(0, &oversized, DEFAULT_MAX_DATAGRAM_LEN, &mut too_big),
        Err(EdgeQuicError::DatagramTooLarge(DEFAULT_MAX_DATAGRAM_LEN + 1))
    );
    let oversized_frame = vec![0u8; DEFAULT_MAX_DATAGRAM_LEN + 1];
    assert_eq!(
        decode_h3_datagram(&oversized_frame, DEFAULT_MAX_DATAGRAM_LEN),
        Err(EdgeQuicError::DatagramTooLarge(DEFAULT_MAX_DATAGRAM_LEN + 1))
    );
}

#[tokio::test]
async fn loopback_valid_ticket_and_bidirectional_v2_datagrams() {
    let server = EdgeQuicServer::bind(test_server_config()).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(401);
    let raw_ticket = ticket.encode();
    assert_eq!(
        ticket.mac,
        hmac_sha256(&ISSUER_SECRET, &raw_ticket[..TICKET_BODY_LEN])
    );
    assert_eq!(SessionTicket::decode(&raw_ticket), Ok(ticket));
    assert_eq!(SessionTicket::decode_hex(&ticket.encode_hex()), Ok(ticket));
    assert_eq!(ticket.verify(&ISSUER_SECRET, NOW_S), Ok(()));
    let client_keys = ticket.derive_session_keys(&ISSUER_SECRET, SERVER_EPOCH);
    let expected_keys = client_keys.clone();

    let server_task = tokio::spawn(async move {
        let session = server.accept_session_at(NOW_S).await.unwrap();
        assert_eq!(session.ticket(), &ticket);
        assert_eq!(session.session_keys(), &expected_keys);
        assert_eq!(session.quarter_stream_id(), 0);

        let mut rx_window = PacketNumberWindow::new();
        let mut plaintext = Vec::new();
        let raw_c2s = session.recv_datagram().await.unwrap();
        let hdr = open_v2_datagram(
            &raw_c2s,
            NonceDirection::ClientToServer,
            &session.session_keys().c2s,
            &mut rx_window,
            &mut plaintext,
        )
        .unwrap();
        assert_eq!(hdr.kind, V2PacketKind::Input);
        assert_eq!(hdr.conn_id, 401);
        assert_eq!(hdr.pn, 1);
        assert_eq!(plaintext, b"client-tick-100");

        let mut reply_sealed = Vec::new();
        seal_v2_datagram(
            V2PacketKind::Bundle,
            401,
            1,
            NonceDirection::ServerToClient,
            &session.session_keys().s2c,
            b"server-bundle-100",
            &mut reply_sealed,
        )
        .unwrap();
        session.send_datagram(&reply_sealed).unwrap();

        let mut cap_buf = Vec::new();
        wrap_datagram_capsule(&reply_sealed, DEFAULT_MAX_DATAGRAM_LEN, &mut cap_buf).unwrap();
        let (unwrapped, _) = unwrap_datagram_capsule(&cap_buf, DEFAULT_MAX_DATAGRAM_LEN).unwrap();
        assert_eq!(unwrapped, reply_sealed.as_slice());

        let second = session.recv_datagram().await.unwrap();
        assert_eq!(second.len(), DEFAULT_MAX_DATAGRAM_LEN - 1);
        session.send_datagram(b"max-ok").unwrap();

        let _ = session.recv_datagram().await;
        server.close().await;
    });

    let client = EdgeQuicClient::connect(addr, test_client_config(), &ticket)
        .await
        .unwrap();
    assert_eq!(client.quarter_stream_id(), 0);

    let mut c2s_sealed = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        401,
        1,
        NonceDirection::ClientToServer,
        &client_keys.c2s,
        b"client-tick-100",
        &mut c2s_sealed,
    )
    .unwrap();
    client.send_datagram(&c2s_sealed).unwrap();

    let raw_s2c = tokio::time::timeout(Duration::from_secs(5), client.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    let mut s2c_window = PacketNumberWindow::new();
    let mut s2c_plain = Vec::new();
    let hdr = open_v2_datagram(
        &raw_s2c,
        NonceDirection::ServerToClient,
        &client_keys.s2c,
        &mut s2c_window,
        &mut s2c_plain,
    )
    .unwrap();
    assert_eq!(hdr.kind, V2PacketKind::Bundle);
    assert_eq!(hdr.conn_id, 401);
    assert_eq!(hdr.pn, 1);
    assert_eq!(s2c_plain, b"server-bundle-100");

    let oversized = vec![0x55u8; DEFAULT_MAX_DATAGRAM_LEN];
    assert_eq!(
        client.send_datagram(&oversized),
        Err(EdgeQuicError::DatagramTooLarge(DEFAULT_MAX_DATAGRAM_LEN + 1))
    );

    let max_valid = vec![0x33u8; DEFAULT_MAX_DATAGRAM_LEN - 1];
    client.send_datagram(&max_valid).unwrap();
    let max_ack = tokio::time::timeout(Duration::from_secs(5), client.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(max_ack, b"max-ok");

    tokio::time::timeout(Duration::from_secs(5), async {
        client.close().await;
        server_task.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loopback_hex_ticket_handshake_succeeds() {
    let server = EdgeQuicServer::bind(test_server_config()).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(402);

    let server_task = tokio::spawn(async move {
        let session = server.accept_session_at(NOW_S).await.unwrap();
        assert_eq!(session.ticket(), &ticket);
        let msg = session.recv_datagram().await.unwrap();
        assert_eq!(msg, b"hex-ticket-ok");
        session.send_datagram(b"hex-ack").unwrap();
        let _ = session.recv_datagram().await;
        server.close().await;
    });

    let client = EdgeQuicClient::connect_hex(addr, test_client_config(), &ticket)
        .await
        .unwrap();
    client.send_datagram(b"hex-ticket-ok").unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), client.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply, b"hex-ack");

    tokio::time::timeout(Duration::from_secs(5), async {
        client.close().await;
        server_task.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tampered_ticket_rejected_before_datagrams() {
    let server = EdgeQuicServer::bind(test_server_config()).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(403);
    let mut raw = ticket.encode();
    raw[raw.len() - 1] ^= 0xFF;
    assert_eq!(
        SessionTicket::decode(&raw)
            .unwrap()
            .verify(&ISSUER_SECRET, NOW_S),
        Err(KeyScheduleError::BadMac)
    );

    let server_task = tokio::spawn(async move {
        let res = server.accept_session_at(NOW_S).await;
        assert!(matches!(res, Err(EdgeQuicError::TicketRejected)));
        server.close().await;
    });

    let client_res = tokio::time::timeout(
        Duration::from_secs(5),
        EdgeQuicClient::connect_with_raw_ticket(addr, test_client_config(), &raw),
    )
    .await
    .unwrap();
    assert!(matches!(client_res, Err(EdgeQuicError::TicketRejected)));

    tokio::time::timeout(Duration::from_secs(5), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn expired_ticket_rejected_before_datagrams() {
    let server = EdgeQuicServer::bind(test_server_config()).unwrap();
    let addr = server.local_addr().unwrap();
    let expired = SessionTicket::issue(
        &ISSUER_SECRET,
        99,
        4,
        404,
        NOW_S - 600,
        NOW_S - 10,
        SERVER_EPOCH,
        [0x2Au8; 16],
        0,
    );
    assert_eq!(
        expired.verify(&ISSUER_SECRET, NOW_S),
        Err(KeyScheduleError::Expired)
    );

    let server_task = tokio::spawn(async move {
        let res = server.accept_session_at(NOW_S).await;
        assert!(matches!(res, Err(EdgeQuicError::TicketRejected)));
        server.close().await;
    });

    let client_res = tokio::time::timeout(
        Duration::from_secs(5),
        EdgeQuicClient::connect(addr, test_client_config(), &expired),
    )
    .await
    .unwrap();
    assert!(matches!(client_res, Err(EdgeQuicError::TicketRejected)));

    tokio::time::timeout(Duration::from_secs(5), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn bad_version_ticket_rejected_before_datagrams() {
    let server = EdgeQuicServer::bind(test_server_config()).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(405);
    let mut raw = ticket.encode();
    raw[0] = 99;
    assert_eq!(SessionTicket::decode(&raw), Err(KeyScheduleError::BadVersion));

    let server_task = tokio::spawn(async move {
        let res = server.accept_session_at(NOW_S).await;
        assert!(matches!(res, Err(EdgeQuicError::TicketRejected)));
        server.close().await;
    });

    let client_res = tokio::time::timeout(
        Duration::from_secs(5),
        EdgeQuicClient::connect_with_raw_ticket(addr, test_client_config(), &raw),
    )
    .await
    .unwrap();
    assert!(matches!(client_res, Err(EdgeQuicError::TicketRejected)));

    tokio::time::timeout(Duration::from_secs(5), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn oversized_datagram_rejected_on_server_and_client() {
    let server = EdgeQuicServer::bind(test_server_config()).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(406);

    let server_task = tokio::spawn(async move {
        let session = server.accept_session_at(NOW_S).await.unwrap();
        let oversized = vec![0xEEu8; DEFAULT_MAX_DATAGRAM_LEN];
        assert_eq!(
            session.send_datagram(&oversized),
            Err(EdgeQuicError::DatagramTooLarge(DEFAULT_MAX_DATAGRAM_LEN + 1))
        );
        let small = session.recv_datagram().await.unwrap();
        assert_eq!(small, b"ok");
        session.send_datagram(b"ok").unwrap();
        let _ = session.recv_datagram().await;
        server.close().await;
    });

    let client = EdgeQuicClient::connect(addr, test_client_config(), &ticket)
        .await
        .unwrap();
    let oversized = vec![0xDDu8; DEFAULT_MAX_DATAGRAM_LEN];
    assert_eq!(
        client.send_datagram(&oversized),
        Err(EdgeQuicError::DatagramTooLarge(DEFAULT_MAX_DATAGRAM_LEN + 1))
    );
    client.send_datagram(b"ok").unwrap();
    let ack = tokio::time::timeout(Duration::from_secs(5), client.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack, b"ok");

    tokio::time::timeout(Duration::from_secs(5), async {
        client.close().await;
        server_task.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn clean_shutdown_with_no_hanging_tasks() {
    let server = EdgeQuicServer::bind(test_server_config()).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(407);

    let accept_task = tokio::spawn(async move {
        let session = server.accept_session_at(NOW_S).await.unwrap();
        let _ = session.recv_datagram().await;
        server.close().await;
    });

    let client = EdgeQuicClient::connect(addr, test_client_config(), &ticket)
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        client.close().await;
        accept_task.await.unwrap();
    })
    .await
    .unwrap();

    let idle_server = EdgeQuicServer::bind(test_server_config()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), idle_server.close())
        .await
        .unwrap();
}

#[allow(deprecated)]
async fn connect_raw_stalled_quic(server_addr: SocketAddr) -> (Endpoint, Connection) {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(TEST_CERT_DER.to_vec()))
        .unwrap();
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![H3_ALPN.to_vec()];
    let quic_tls = QuicClientConfig::try_from(tls).unwrap();

    let mut transport = TransportConfig::default();
    transport.datagram_receive_buffer_size(Some(65_536));
    transport.keep_alive_interval(Some(Duration::from_millis(100)));

    let mut client_cfg = ClientConfig::new(Arc::new(quic_tls));
    client_cfg.transport_config(Arc::new(transport));

    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    let mut endpoint = Endpoint::client(bind_addr).unwrap();
    endpoint.set_default_client_config(client_cfg);
    let conn = endpoint
        .connect(server_addr, "localhost")
        .unwrap()
        .await
        .unwrap();
    (endpoint, conn)
}

#[tokio::test]
async fn stalled_peer_does_not_block_valid_client_and_times_out() {
    let mut cfg = test_server_config();
    cfg.admission_timeout = Duration::from_millis(600);
    let server = EdgeQuicServer::bind(cfg).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(501);
    let client_keys = ticket.derive_session_keys(&ISSUER_SECRET, SERVER_EPOCH);

    let server_task = tokio::spawn(async move {
        let session = server.accept_session_at(NOW_S).await.unwrap();
        assert_eq!(session.ticket(), &ticket);

        let mut rx_window = PacketNumberWindow::new();
        let mut plaintext = Vec::new();
        let raw_c2s = session.recv_datagram().await.unwrap();
        let hdr = open_v2_datagram(
            &raw_c2s,
            NonceDirection::ClientToServer,
            &session.session_keys().c2s,
            &mut rx_window,
            &mut plaintext,
        )
        .unwrap();
        assert_eq!(hdr.kind, V2PacketKind::Input);
        assert_eq!(hdr.conn_id, 501);
        assert_eq!(plaintext, b"valid-past-stalled");

        let mut reply = Vec::new();
        seal_v2_datagram(
            V2PacketKind::Bundle,
            501,
            1,
            NonceDirection::ServerToClient,
            &session.session_keys().s2c,
            b"server-admitted-ok",
            &mut reply,
        )
        .unwrap();
        session.send_datagram(&reply).unwrap();

        let _ = session.recv_datagram().await;
        server
    });

    let (stalled_ep, stalled_conn) = tokio::time::timeout(
        Duration::from_secs(3),
        connect_raw_stalled_quic(addr),
    )
    .await
    .unwrap();

    let client = tokio::time::timeout(
        Duration::from_secs(3),
        EdgeQuicClient::connect(addr, test_client_config(), &ticket),
    )
    .await
    .unwrap()
    .unwrap();

    assert!(stalled_conn.close_reason().is_none());

    let mut c2s = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        501,
        1,
        NonceDirection::ClientToServer,
        &client_keys.c2s,
        b"valid-past-stalled",
        &mut c2s,
    )
    .unwrap();
    client.send_datagram(&c2s).unwrap();

    let raw_s2c = tokio::time::timeout(Duration::from_secs(3), client.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    let mut s2c_window = PacketNumberWindow::new();
    let mut s2c_plain = Vec::new();
    let hdr = open_v2_datagram(
        &raw_s2c,
        NonceDirection::ServerToClient,
        &client_keys.s2c,
        &mut s2c_window,
        &mut s2c_plain,
    )
    .unwrap();
    assert_eq!(hdr.kind, V2PacketKind::Bundle);
    assert_eq!(hdr.conn_id, 501);
    assert_eq!(s2c_plain, b"server-admitted-ok");

    let closed_err = tokio::time::timeout(Duration::from_secs(3), stalled_conn.closed())
        .await
        .unwrap();
    match closed_err {
        ConnectionError::ApplicationClosed(close) => {
            assert_eq!(
                close.error_code.into_inner(),
                u64::from(CLOSE_ADMISSION_TIMEOUT)
            );
        }
        other => panic!("expected application close with timeout code, got {other:?}"),
    }

    tokio::time::timeout(Duration::from_secs(3), async {
        client.close().await;
        let server = server_task.await.unwrap();
        stalled_ep.close(VarInt::from_u32(H3_NO_ERROR), b"test done");
        stalled_ep.wait_idle().await;
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn duplicate_session_ticket_rejected_on_second_connection() {
    let server = EdgeQuicServer::bind(test_server_config()).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(502);
    let fresh_ticket = valid_ticket(503);

    let server_task = tokio::spawn(async move {
        let session1 = server.accept_session_at(NOW_S).await.unwrap();
        assert_eq!(session1.ticket(), &ticket);

        let dup_live = server.accept_session_at(NOW_S).await;
        assert!(matches!(dup_live, Err(EdgeQuicError::TicketRejected)));

        let msg = session1.recv_datagram().await.unwrap();
        assert_eq!(msg, b"primary-still-alive");
        session1.send_datagram(b"primary-ack").unwrap();
        let _ = session1.recv_datagram().await;

        let dup_after_close = server.accept_session_at(NOW_S).await;
        assert!(matches!(dup_after_close, Err(EdgeQuicError::TicketRejected)));

        let session2 = server.accept_session_at(NOW_S).await.unwrap();
        assert_eq!(session2.ticket(), &fresh_ticket);
        let msg2 = session2.recv_datagram().await.unwrap();
        assert_eq!(msg2, b"fresh-ok");
        session2.send_datagram(b"fresh-ack").unwrap();
        let _ = session2.recv_datagram().await;

        server.close().await;
    });

    let client1 = EdgeQuicClient::connect(addr, test_client_config(), &ticket)
        .await
        .unwrap();

    let dup_res = tokio::time::timeout(
        Duration::from_secs(3),
        EdgeQuicClient::connect(addr, test_client_config(), &ticket),
    )
    .await
    .unwrap();
    assert!(matches!(dup_res, Err(EdgeQuicError::TicketRejected)));

    client1.send_datagram(b"primary-still-alive").unwrap();
    let ack1 = tokio::time::timeout(Duration::from_secs(3), client1.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack1, b"primary-ack");
    client1.close().await;

    let dup_res2 = tokio::time::timeout(
        Duration::from_secs(3),
        EdgeQuicClient::connect(addr, test_client_config(), &ticket),
    )
    .await
    .unwrap();
    assert!(matches!(dup_res2, Err(EdgeQuicError::TicketRejected)));

    let client2 = EdgeQuicClient::connect(addr, test_client_config(), &fresh_ticket)
        .await
        .unwrap();
    client2.send_datagram(b"fresh-ok").unwrap();
    let ack2 = tokio::time::timeout(Duration::from_secs(3), client2.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack2, b"fresh-ack");

    tokio::time::timeout(Duration::from_secs(3), async {
        client2.close().await;
        server_task.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn split_accept_incoming_and_admit_connection_times_out_stalled_peer() {
    let mut cfg = test_server_config();
    cfg.admission_timeout = Duration::from_millis(250);
    let server = Arc::new(EdgeQuicServer::bind(cfg).unwrap());
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(504);

    let srv_stalled = Arc::clone(&server);
    let stalled_admit = tokio::spawn(async move {
        let incoming = srv_stalled.accept_incoming().await.unwrap();
        let conn = incoming.await.unwrap();
        srv_stalled.admit_connection(conn, NOW_S).await
    });

    let (stalled_ep, stalled_conn) = tokio::time::timeout(
        Duration::from_secs(3),
        connect_raw_stalled_quic(addr),
    )
    .await
    .unwrap();

    let stalled_res = tokio::time::timeout(Duration::from_secs(3), stalled_admit)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(stalled_res, Err(EdgeQuicError::Io(_))));

    let closed_err = tokio::time::timeout(Duration::from_secs(3), stalled_conn.closed())
        .await
        .unwrap();
    match closed_err {
        ConnectionError::ApplicationClosed(close) => {
            assert_eq!(
                close.error_code.into_inner(),
                u64::from(CLOSE_ADMISSION_TIMEOUT)
            );
        }
        other => panic!("expected timeout application close, got {other:?}"),
    }

    let srv_valid = Arc::clone(&server);
    let valid_admit = tokio::spawn(async move {
        let incoming = srv_valid.accept_incoming().await.unwrap();
        let conn = incoming.await.unwrap();
        let session = srv_valid.admit_connection(conn, NOW_S).await.unwrap();
        let msg = session.recv_datagram().await.unwrap();
        assert_eq!(msg, b"split-ok");
        session.send_datagram(b"split-ack").unwrap();
        let _ = session.recv_datagram().await;
    });

    let client = EdgeQuicClient::connect(addr, test_client_config(), &ticket)
        .await
        .unwrap();
    client.send_datagram(b"split-ok").unwrap();
    let ack = tokio::time::timeout(Duration::from_secs(3), client.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack, b"split-ack");

    tokio::time::timeout(Duration::from_secs(3), async {
        client.close().await;
        valid_admit.await.unwrap();
        stalled_ep.close(VarInt::from_u32(H3_NO_ERROR), b"test done");
        stalled_ep.wait_idle().await;
        let server = Arc::try_unwrap(server).ok().unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shutdown_cancels_pending_stalled_admission_without_hanging() {
    let mut cfg = test_server_config();
    cfg.admission_timeout = Duration::from_secs(30);
    let server = EdgeQuicServer::bind(cfg).unwrap();
    let addr = server.local_addr().unwrap();
    let ticket = valid_ticket(505);

    let server_task = tokio::spawn(async move {
        let session = server.accept_session_at(NOW_S).await.unwrap();
        let _ = session.recv_datagram().await;
        server.close().await;
    });

    let (stalled_ep, stalled_conn) = tokio::time::timeout(
        Duration::from_secs(3),
        connect_raw_stalled_quic(addr),
    )
    .await
    .unwrap();

    let client = tokio::time::timeout(
        Duration::from_secs(3),
        EdgeQuicClient::connect(addr, test_client_config(), &ticket),
    )
    .await
    .unwrap()
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        client.close().await;
        server_task.await.unwrap();
        let _ = stalled_conn.closed().await;
        stalled_ep.close(VarInt::from_u32(H3_NO_ERROR), b"test done");
        stalled_ep.wait_idle().await;
    })
    .await
    .unwrap();
}

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

use armada_core::identity::{compute_sas, DeviceIdentity};
use armada_core::messages::MAX_MESSAGE_HISTORY;
use armada_core::protocol::{
    normalize_share_title, read_control_message, read_frame, read_json_frame, validate_share_url,
    write_control_message, write_frame, write_json_frame, BatteryState, BatteryStatusPayload,
    CapabilitiesUpdatedPayload, ConnectionState, ControlMessage, DataStreamFooter, DataStreamHeader,
    DeviceType, FileAcceptPayload, FileOfferItem, FileOfferPayload, FormFactor, HelloPayload,
    PairRequestPayload, PairResponsePayload, PingPayload, ShareUrlPayload, TextMessagePayload,
    MAX_FRAME_LEN, MAX_SHARE_TITLE_CHARS, MAX_SHARE_URL_BYTES, MAX_TEXT_MESSAGE_BYTES,
    PROTOCOL_VERSION, STREAM_CONTROL, STREAM_DATA,
};
use armada_core::sms::{
    SmsAttachmentInfo, SmsConversationSummary, SmsConversationsRequestPayload,
    SmsConversationsResponsePayload, SmsMessage, SmsMessagesRequestPayload,
    SmsMessagesResponsePayload, SmsNotificationDismissedPayload, SmsNotificationPayload,
    SmsReplyPayload, SmsReplyResultPayload, SmsStyleKind, SmsStyleSpan, SmsTransport,
};
use armada_core::tls::{peer_cert_fingerprint, ArmadaTlsContext};
use armada_core::{
    ArmadaConfig, ArmadaEvent, ArmadaNode, ConnectionTransport, DiscoverySource, MessageDirection,
    MessageStorageMode, PairedDeviceStore, StaticBatteryProvider, StaticTailscaleProvider,
    TailscalePeer, TailscaleProvider, TailscaleSnapshot, TransferStatus,
};

fn test_config(name: &str, dir: &Path) -> ArmadaConfig {
    let mut cfg = ArmadaConfig::with_dirs(name, dir.join("data"), dir.join("downloads"));
    cfg.tcp_port = 0;
    cfg.udp_port = 0;
    cfg.enable_udp = false;
    cfg.enable_mdns = false;
    cfg.enable_netlink = false;
    cfg.enable_tailscale = false;
    cfg.heartbeat_interval = Duration::from_millis(250);
    cfg.base_backoff = Duration::from_millis(80);
    cfg.max_backoff = Duration::from_millis(400);
    cfg
}

async fn wait_for_event<F>(
    rx: &mut broadcast::Receiver<ArmadaEvent>,
    timeout: Duration,
    mut pred: F,
) -> ArmadaEvent
where
    F: FnMut(&ArmadaEvent) -> bool,
{
    tokio::time::timeout(timeout, async {
        loop {
            match rx.recv().await {
                Ok(evt) if pred(&evt) => return evt,
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("event channel closed: {e}"),
            }
        }
    })
    .await
    .expect("timed out waiting for expected ArmadaEvent")
}

#[tokio::test]
async fn protocol_framing_and_sas_determinism() {
    let fp_a = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let fp_b = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    let sas1 = compute_sas(fp_a, fp_b);
    let sas2 = compute_sas(fp_b, fp_a);
    assert_eq!(sas1, sas2);
    assert_eq!(sas1.len(), 9);
    assert_eq!(&sas1[4..5], "-");
    // Expected SHA256("<fp_a>:<fp_b>") first 4 bytes BE % 100_000_000:
    // Let's assert exact format & compute directly to lock vector across Rust and Kotlin:
    let digest = Sha256::digest(format!("{fp_a}:{fp_b}").as_bytes());
    let n = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 100_000_000;
    assert_eq!(sas1, format!("{:04}-{:04}", n / 10_000, n % 10_000));

    let msg = ControlMessage::Hello(HelloPayload {
        device_id: "id-1".into(),
        device_name: "fedora".into(),
        device_type: DeviceType::Linux,
        protocol_version: PROTOCOL_VERSION,
        tcp_port: 51716,
        cert_fingerprint: fp_a.into(),
        tailscale_ip: None,
        capabilities: Some(vec!["files".into(), "messages".into()]),
        form_factor: Some(armada_core::FormFactor::Laptop),
        relay_supported: Some(true),
        relay_enabled: Some(true),
        relayed_via: None,
        prefer_this_route: None,
    });
    let mut buf = Vec::new();
    write_control_message(&mut buf, &msg).await.unwrap();
    let mut cursor = &buf[..];
    let decoded = read_control_message(&mut cursor).await.unwrap();
    assert_eq!(msg, decoded);

    // Frame length limits
    let too_big = vec![0u8; MAX_FRAME_LEN + 1];
    let mut out = Vec::new();
    assert!(write_frame(&mut out, &too_big).await.is_err());

    let bad_len = ((MAX_FRAME_LEN as u32) + 1).to_be_bytes();
    let mut bad_cur = &bad_len[..];
    assert!(read_frame(&mut bad_cur).await.is_err());

    // TextMessage framing & auth flag
    let txt = ControlMessage::TextMessage(TextMessagePayload {
        message_id: "msg-1".into(),
        text: "héllo \u{2603}".into(),
    });
    assert_eq!(txt.msg_type(), "text_message");
    assert!(txt.requires_authentication());
    let mut txt_buf = Vec::new();
    write_control_message(&mut txt_buf, &txt).await.unwrap();
    let mut txt_cur = &txt_buf[..];
    let txt_decoded = read_control_message(&mut txt_cur).await.unwrap();
    assert_eq!(txt, txt_decoded);

    // ShareUrl framing & auth flag
    let share = ControlMessage::ShareUrl(ShareUrlPayload {
        share_id: "share-1".into(),
        url: "https://example.com/a?b=1&c=2".into(),
        title: Some("Example Title".into()),
    });
    assert_eq!(share.msg_type(), "share_url");
    assert!(share.requires_authentication());
    let mut share_buf = Vec::new();
    write_control_message(&mut share_buf, &share).await.unwrap();
    let mut share_cur = &share_buf[..];
    let share_decoded = read_control_message(&mut share_cur).await.unwrap();
    assert_eq!(share, share_decoded);
}

#[tokio::test]
async fn identity_persistence_and_mtls_loopback() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let id_a1 = DeviceIdentity::load_or_create(dir_a.path()).unwrap();
    let id_a2 = DeviceIdentity::load_or_create(dir_a.path()).unwrap();
    assert_eq!(id_a1.device_id, id_a2.device_id);
    assert_eq!(id_a1.cert_fingerprint, id_a2.cert_fingerprint);
    assert_eq!(id_a1.spki_fingerprint, id_a2.spki_fingerprint);

    let id_b = DeviceIdentity::load_or_create(dir_b.path()).unwrap();
    assert_ne!(id_a1.device_id, id_b.device_id);

    let tls_a = ArmadaTlsContext::new(&id_a1).unwrap();
    let tls_b = ArmadaTlsContext::new(&id_b).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let expected_b_fp = id_b.cert_fingerprint.clone();
    let srv = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut s = tls_a.acceptor.accept(tcp).await.unwrap();
        let peer_fp = peer_cert_fingerprint(s.get_ref().1.peer_certificates()).unwrap();
        assert_eq!(peer_fp, expected_b_fp);
        let mut b = [0u8; 4];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
        s.write_all(b"pong").await.unwrap();
    });

    let tcp = TcpStream::connect(addr).await.unwrap();
    let mut c = tls_b
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), tcp)
        .await
        .unwrap();
    let server_fp = peer_cert_fingerprint(c.get_ref().1.peer_certificates()).unwrap();
    assert_eq!(server_fp, id_a1.cert_fingerprint);
    c.write_all(b"ping").await.unwrap();
    c.flush().await.unwrap();
    let mut resp = [0u8; 4];
    c.read_exact(&mut resp).await.unwrap();
    assert_eq!(&resp, b"pong");
    srv.await.unwrap();
}

#[tokio::test]
async fn unpaired_auth_gate_rejects_privileged_messages() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let info_a = node_a.local_info().await;

    let id_b = DeviceIdentity::load_or_create(&dir_b.path().join("data")).unwrap();
    let tls_b = ArmadaTlsContext::new(&id_b).unwrap();

    let tcp = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        info_a.tcp_port,
    ))
    .await
    .unwrap();
    let mut stream = tls_b
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), tcp)
        .await
        .unwrap();
    stream.write_all(&[STREAM_CONTROL]).await.unwrap();

    let hello_b = ControlMessage::Hello(HelloPayload {
        device_id: id_b.device_id.clone(),
        device_name: "raw-client".into(),
        device_type: DeviceType::Android,
        protocol_version: PROTOCOL_VERSION,
        tcp_port: 55555,
        cert_fingerprint: id_b.cert_fingerprint.clone(),
        tailscale_ip: None,
        capabilities: None,
        form_factor: None,
        relay_supported: None,
        relay_enabled: None,
        relayed_via: None,
        prefer_this_route: None,
    });
    write_control_message(&mut stream, &hello_b).await.unwrap();
    let first = read_control_message(&mut stream).await.unwrap();
    assert!(matches!(first, ControlMessage::Hello(_)));

    // Try BatteryStatus while unpaired
    write_control_message(
        &mut stream,
        &ControlMessage::BatteryStatus(BatteryStatusPayload {
            level: Some(50),
            is_charging: false,
            is_present: true,
        }),
    )
    .await
    .unwrap();
    let err1 = read_control_message(&mut stream).await.unwrap();
    match err1 {
        ControlMessage::Error(e) => assert_eq!(e.code, "UNAUTHENTICATED"),
        other => panic!("expected UNAUTHENTICATED error, got {other:?}"),
    }

    // Try FileOffer while unpaired
    write_control_message(
        &mut stream,
        &ControlMessage::FileOffer(FileOfferPayload {
            transfer_id: "t1".into(),
            items: vec![FileOfferItem {
                file_id: "f1".into(),
                name: "x.txt".into(),
                size: 5,
                mime_type: None,
            }],
        }),
    )
    .await
    .unwrap();
    let err2 = read_control_message(&mut stream).await.unwrap();
    match err2 {
        ControlMessage::Error(e) => assert_eq!(e.code, "UNAUTHENTICATED"),
        other => panic!("expected UNAUTHENTICATED error, got {other:?}"),
    }

    // Try TextMessage while unpaired
    write_control_message(
        &mut stream,
        &ControlMessage::TextMessage(TextMessagePayload {
            message_id: "m1".into(),
            text: "hi".into(),
        }),
    )
    .await
    .unwrap();
    let err3 = read_control_message(&mut stream).await.unwrap();
    match err3 {
        ControlMessage::Error(e) => assert_eq!(e.code, "UNAUTHENTICATED"),
        other => panic!("expected UNAUTHENTICATED error, got {other:?}"),
    }
    assert!(node_a.list_messages(None).await.is_empty());

    // Try ShareUrl while unpaired
    write_control_message(
        &mut stream,
        &ControlMessage::ShareUrl(ShareUrlPayload {
            share_id: "s1".into(),
            url: "https://example.com".into(),
            title: Some("Example".into()),
        }),
    )
    .await
    .unwrap();
    let err4 = read_control_message(&mut stream).await.unwrap();
    match err4 {
        ControlMessage::Error(e) => assert_eq!(e.code, "UNAUTHENTICATED"),
        other => panic!("expected UNAUTHENTICATED error, got {other:?}"),
    }

    // Try CapabilitiesUpdated while unpaired
    write_control_message(
        &mut stream,
        &ControlMessage::CapabilitiesUpdated(CapabilitiesUpdatedPayload {
            capabilities: vec!["files".into()],
            form_factor: Some(FormFactor::Tablet),
        }),
    )
    .await
    .unwrap();
    let err5 = read_control_message(&mut stream).await.unwrap();
    match err5 {
        ControlMessage::Error(e) => assert_eq!(e.code, "UNAUTHENTICATED"),
        other => panic!("expected UNAUTHENTICATED error, got {other:?}"),
    }

    node_a.shutdown().await;
}

#[tokio::test]
async fn pairing_reconnect_without_discovery_and_unpairing() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let bat_b = Arc::new(StaticBatteryProvider::new(BatteryState {
        level: Some(82),
        is_charging: true,
        is_present: true,
    }));

    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let node_b = ArmadaNode::start(test_config("node-b", dir_b.path()), Some(bat_b.clone()))
        .await
        .unwrap();

    let mut rx_a = node_a.subscribe();
    let mut rx_b = node_b.subscribe();

    let info_a = node_a.local_info().await;
    let info_b = node_b.local_info().await;
    let b_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), info_b.tcp_port);

    let (peer_b_id, sas_a) = node_a.request_pair_by_address(b_addr).await.unwrap();
    assert_eq!(peer_b_id, info_b.device_id);

    let evt = wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { .. })
    })
    .await;
    match evt {
        ArmadaEvent::PairingRequested {
            device_id,
            verification_code,
            ..
        } => {
            assert_eq!(device_id, info_a.device_id);
            assert_eq!(verification_code, sas_a);
        }
        _ => unreachable!(),
    }

    node_b.approve_pair(&info_a.device_id).await.unwrap();

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::Paired { .. })
    })
    .await;
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::BatteryUpdated {
                battery: BatteryState {
                    level: Some(82),
                    is_charging: true,
                    is_present: true
                },
                ..
            }
        )
    })
    .await;

    // Shut down B and verify A goes to Reconnecting
    let b_port = info_b.tcp_port;
    node_b.shutdown().await;
    drop(node_b);

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::PeerStateChanged {
                state: ConnectionState::Reconnecting,
                ..
            }
        )
    })
    .await;

    // Restart B on SAME data_dir & SAME TCP port with UDP+mDNS disabled -> A reconnects via remembered address!
    let mut cfg_b2 = test_config("node-b", dir_b.path());
    cfg_b2.tcp_port = b_port;
    let node_b2 = ArmadaNode::start(cfg_b2, Some(bat_b)).await.unwrap();

    wait_for_event(&mut rx_a, Duration::from_secs(8), |e| {
        matches!(
            e,
            ArmadaEvent::PeerStateChanged {
                state: ConnectionState::ConnectedAuthenticated,
                ..
            }
        )
    })
    .await;

    let peers_a = node_a.list_peers().await;
    assert_eq!(peers_a.len(), 1);
    assert!(peers_a[0].paired);
    assert_eq!(peers_a[0].state, ConnectionState::ConnectedAuthenticated);

    // Test unpair
    let mut rx_b2 = node_b2.subscribe();
    node_a.unpair_device(&info_b.device_id).await.unwrap();
    wait_for_event(&mut rx_b2, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::Unpaired { .. })
    })
    .await;
    assert!(node_a.list_peers().await.iter().all(|p| !p.paired));
    assert!(node_b2.list_peers().await.iter().all(|p| !p.paired));

    node_a.shutdown().await;
    node_b2.shutdown().await;
}

#[tokio::test]
async fn key_mismatch_rejects_spoofed_peer() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let node_b = ArmadaNode::start(test_config("node-b", dir_b.path()), None)
        .await
        .unwrap();
    let mut rx_a = node_a.subscribe();
    let mut rx_b = node_b.subscribe();

    let info_a = node_a.local_info().await;
    let info_b = node_b.local_info().await;
    node_a
        .request_pair_by_address(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            info_b.tcp_port,
        ))
        .await
        .unwrap();
    wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { .. })
    })
    .await;
    node_b.approve_pair(&info_a.device_id).await.unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::Paired { .. })
    })
    .await;

    node_b.shutdown().await;
    drop(node_b);

    // Replace B's cert.pem & key.pem while preserving B's device_id in identity.json!
    std::fs::remove_file(dir_b.path().join("data/cert.pem")).unwrap();
    std::fs::remove_file(dir_b.path().join("data/key.pem")).unwrap();

    let mut cfg_b2 = test_config("node-b-spoof", dir_b.path());
    cfg_b2.tcp_port = 0;
    let node_b_spoof = ArmadaNode::start(cfg_b2, None).await.unwrap();
    let spoof_port = node_b_spoof.local_info().await.tcp_port;

    let res = node_a
        .connect_by_address(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), spoof_port))
        .await;
    assert!(res.is_err());

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::SecurityError { code, .. } if code == "KEY_MISMATCH")
    })
    .await;

    node_a.shutdown().await;
    node_b_spoof.shutdown().await;
}

#[tokio::test]
async fn multifile_streaming_and_cancellation() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let src_dir = TempDir::new().unwrap();

    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let node_b = ArmadaNode::start(test_config("node-b", dir_b.path()), None)
        .await
        .unwrap();
    let mut rx_a = node_a.subscribe();
    let mut rx_b = node_b.subscribe();

    let info_a = node_a.local_info().await;
    let info_b = node_b.local_info().await;
    node_a
        .request_pair_by_address(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            info_b.tcp_port,
        ))
        .await
        .unwrap();
    wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { .. })
    })
    .await;
    node_b.approve_pair(&info_a.device_id).await.unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::Paired { .. })
    })
    .await;

    // 1. Multi-file transfer (text + 2 MiB binary)
    let file1 = src_dir.path().join("hello.txt");
    let file2 = src_dir.path().join("blob.bin");
    std::fs::write(&file1, b"Hello Armada cross-device!").unwrap();
    let blob: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    std::fs::write(&file2, &blob).unwrap();

    let expected_sha1 = Sha256::digest(b"Hello Armada cross-device!");
    let expected_sha2 = Sha256::digest(&blob);

    let snap = node_a
        .send_files(&info_b.device_id, vec![file1, file2])
        .await
        .unwrap();

    let done_b = wait_for_event(&mut rx_b, Duration::from_secs(10), |e| {
        matches!(e, ArmadaEvent::TransferCompleted { transfer } if transfer.transfer_id == snap.transfer_id)
    })
    .await;
    wait_for_event(&mut rx_a, Duration::from_secs(10), |e| {
        matches!(e, ArmadaEvent::TransferCompleted { transfer } if transfer.transfer_id == snap.transfer_id)
    })
    .await;

    if let ArmadaEvent::TransferCompleted { transfer } = done_b {
        assert_eq!(transfer.status, TransferStatus::Completed);
        assert_eq!(transfer.items.len(), 2);
        let recv1 = std::fs::read(dir_b.path().join("downloads/hello.txt")).unwrap();
        let recv2 = std::fs::read(dir_b.path().join("downloads/blob.bin")).unwrap();
        assert_eq!(Sha256::digest(&recv1), expected_sha1);
        assert_eq!(Sha256::digest(&recv2), expected_sha2);
    }

    // 2. Mid-transfer cancellation (24 MiB file)
    let big_file = src_dir.path().join("huge.bin");
    let big_data = vec![0xABu8; 24 * 1024 * 1024];
    std::fs::write(&big_file, &big_data).unwrap();

    let cancel_snap = node_a
        .send_files(&info_b.device_id, vec![big_file])
        .await
        .unwrap();

    // Cancel as soon as progress begins or immediately after offer
    let _ = wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::TransferProgress { transfer }
                | ArmadaEvent::TransferOffered { transfer }
                if transfer.transfer_id == cancel_snap.transfer_id
        )
    })
    .await;
    node_a.cancel_transfer(&cancel_snap.transfer_id).await.unwrap();

    wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::TransferCancelled { transfer } if transfer.transfer_id == cancel_snap.transfer_id)
    })
    .await;

    // Brief yield for cleanup then ensure no .armada.part left behind
    tokio::time::sleep(Duration::from_millis(150)).await;
    for entry in std::fs::read_dir(dir_b.path().join("downloads")).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        assert!(
            !name.ends_with(".armada.part"),
            "found leftover temp file: {name}"
        );
    }

    // Control connection must still be healthy after cancel!
    let peers_a = node_a.list_peers().await;
    assert_eq!(peers_a[0].state, ConnectionState::ConnectedAuthenticated);

    node_a.shutdown().await;
    node_b.shutdown().await;
}

#[tokio::test]
async fn udp_discovery_loopback_and_network_change() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut cfg_a = test_config("node-a", dir_a.path());
    cfg_a.enable_udp = true;
    cfg_a.udp_port = 0;

    let node_a = ArmadaNode::start(cfg_a, None).await.unwrap();
    let mut rx_a = node_a.subscribe();
    let info_a = node_a.local_info().await;
    let udp_a = info_a.udp_port.unwrap();

    let mut cfg_b = test_config("node-b", dir_b.path());
    cfg_b.enable_udp = true;
    cfg_b.udp_port = 0;
    cfg_b.udp_unicast_targets = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), udp_a)];

    let node_b = ArmadaNode::start(cfg_b, None).await.unwrap();
    let mut rx_b = node_b.subscribe();
    let info_b = node_b.local_info().await;

    let evt_a = wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::DiscoveryFound { device_id, .. } if device_id == &info_b.device_id)
    })
    .await;
    assert!(matches!(evt_a, ArmadaEvent::DiscoveryFound { .. }));

    let evt_b = wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::DiscoveryFound { device_id, .. } if device_id == &info_a.device_id)
    })
    .await;
    assert!(matches!(evt_b, ArmadaEvent::DiscoveryFound { .. }));

    node_a.on_network_changed().await;
    node_b.on_network_changed().await;

    node_a.shutdown().await;
    node_b.shutdown().await;
}

async fn read_until_file_accept<R: tokio::io::AsyncRead + Unpin>(
    stream: &mut R,
    transfer_id: &str,
) -> FileAcceptPayload {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match read_control_message(stream).await.unwrap() {
                ControlMessage::FileAccept(acc) if acc.transfer_id == transfer_id => return acc,
                _ => continue,
            }
        }
    })
    .await
    .expect("timed out waiting for FileAccept")
}

#[tokio::test]
async fn incoming_transfer_abrupt_eof_and_stall_timeout_fail_cleanly() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut cfg_a = test_config("node-a", dir_a.path());
    cfg_a.heartbeat_interval = Duration::from_secs(5);
    cfg_a.transfer_idle_timeout = Duration::from_millis(400);
    let node_a = ArmadaNode::start(cfg_a, None).await.unwrap();
    let mut rx_a = node_a.subscribe();
    let info_a = node_a.local_info().await;

    let id_b = DeviceIdentity::load_or_create(&dir_b.path().join("data")).unwrap();
    let tls_b = ArmadaTlsContext::new(&id_b).unwrap();

    let tcp = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        info_a.tcp_port,
    ))
    .await
    .unwrap();
    let mut ctrl = tls_b
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), tcp)
        .await
        .unwrap();
    ctrl.write_all(&[STREAM_CONTROL]).await.unwrap();
    write_control_message(
        &mut ctrl,
        &ControlMessage::Hello(HelloPayload {
            device_id: id_b.device_id.clone(),
            device_name: "raw-sender".into(),
            device_type: DeviceType::Android,
            protocol_version: PROTOCOL_VERSION,
            tcp_port: 55556,
            cert_fingerprint: id_b.cert_fingerprint.clone(),
            tailscale_ip: None,
            capabilities: None,
            form_factor: None,
            relay_supported: None,
            relay_enabled: None,
            relayed_via: None,
            prefer_this_route: None,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        read_control_message(&mut ctrl).await.unwrap(),
        ControlMessage::Hello(_)
    ));

    let sas = compute_sas(&id_b.cert_fingerprint, &info_a.cert_fingerprint);
    write_control_message(
        &mut ctrl,
        &ControlMessage::PairRequest(PairRequestPayload {
            device_id: id_b.device_id.clone(),
            device_name: "raw-sender".into(),
            device_type: DeviceType::Android,
            cert_fingerprint: id_b.cert_fingerprint.clone(),
            verification_code: sas,
        }),
    )
    .await
    .unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { .. })
    })
    .await;
    node_a.approve_pair(&id_b.device_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                read_control_message(&mut ctrl).await.unwrap(),
                ControlMessage::PairResponse(PairResponsePayload { accepted: true, .. })
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();

    // 1. Abrupt EOF mid-transfer
    write_control_message(
        &mut ctrl,
        &ControlMessage::FileOffer(FileOfferPayload {
            transfer_id: "t-eof".into(),
            items: vec![FileOfferItem {
                file_id: "f1".into(),
                name: "partial_eof.bin".into(),
                size: 1024 * 1024,
                mime_type: None,
            }],
        }),
    )
    .await
    .unwrap();
    let acc1 = read_until_file_accept(&mut ctrl, "t-eof").await;
    assert!(acc1.accepted);

    let data_tcp1 = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        info_a.tcp_port,
    ))
    .await
    .unwrap();
    let mut data1 = tls_b
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), data_tcp1)
        .await
        .unwrap();
    data1.write_all(&[STREAM_DATA]).await.unwrap();
    write_json_frame(
        &mut data1,
        &DataStreamHeader {
            version: 1,
            transfer_id: "t-eof".into(),
            file_id: "f1".into(),
            auth_token: acc1.auth_token.unwrap(),
        },
    )
    .await
    .unwrap();
    write_frame(&mut data1, &vec![0x11u8; 65_536]).await.unwrap();
    data1.flush().await.unwrap();
    drop(data1);

    let evt1 = wait_for_event(&mut rx_a, Duration::from_secs(3), |e| {
        matches!(e, ArmadaEvent::TransferFailed { transfer } if transfer.transfer_id == "t-eof")
    })
    .await;
    if let ArmadaEvent::TransferFailed { transfer } = evt1 {
        assert_eq!(transfer.status, TransferStatus::Failed);
    }
    let snaps1 = node_a.list_transfers().await;
    assert_eq!(
        snaps1
            .iter()
            .find(|t| t.transfer_id == "t-eof")
            .unwrap()
            .status,
        TransferStatus::Failed
    );
    for entry in std::fs::read_dir(dir_a.path().join("downloads")).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        assert!(!name.ends_with(".armada.part"), "leftover part file: {name}");
    }

    // 2. Stalled/half-open data stream mid-transfer
    write_control_message(
        &mut ctrl,
        &ControlMessage::FileOffer(FileOfferPayload {
            transfer_id: "t-stall".into(),
            items: vec![FileOfferItem {
                file_id: "f1".into(),
                name: "partial_stall.bin".into(),
                size: 1024 * 1024,
                mime_type: None,
            }],
        }),
    )
    .await
    .unwrap();
    let acc2 = read_until_file_accept(&mut ctrl, "t-stall").await;
    assert!(acc2.accepted);

    let data_tcp2 = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        info_a.tcp_port,
    ))
    .await
    .unwrap();
    let mut data2 = tls_b
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), data_tcp2)
        .await
        .unwrap();
    data2.write_all(&[STREAM_DATA]).await.unwrap();
    write_json_frame(
        &mut data2,
        &DataStreamHeader {
            version: 1,
            transfer_id: "t-stall".into(),
            file_id: "f1".into(),
            auth_token: acc2.auth_token.unwrap(),
        },
    )
    .await
    .unwrap();
    write_frame(&mut data2, &vec![0x22u8; 65_536]).await.unwrap();
    data2.flush().await.unwrap();

    // Hold data2 open without writing more -> idle timeout must fail the transfer
    let evt2 = wait_for_event(&mut rx_a, Duration::from_secs(3), |e| {
        matches!(e, ArmadaEvent::TransferFailed { transfer } if transfer.transfer_id == "t-stall")
    })
    .await;
    if let ArmadaEvent::TransferFailed { transfer } = evt2 {
        assert_eq!(transfer.status, TransferStatus::Failed);
    }
    let snaps2 = node_a.list_transfers().await;
    assert_eq!(
        snaps2
            .iter()
            .find(|t| t.transfer_id == "t-stall")
            .unwrap()
            .status,
        TransferStatus::Failed
    );
    for entry in std::fs::read_dir(dir_a.path().join("downloads")).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        assert!(!name.ends_with(".armada.part"), "leftover part file: {name}");
    }

    drop(data2);
    drop(ctrl);
    node_a.shutdown().await;
}

#[tokio::test]
async fn outgoing_transfer_stalled_ack_times_out_and_fails() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let src_dir = TempDir::new().unwrap();

    let mut cfg_a = test_config("node-a", dir_a.path());
    cfg_a.heartbeat_interval = Duration::from_secs(5);
    cfg_a.transfer_idle_timeout = Duration::from_millis(400);
    let node_a = ArmadaNode::start(cfg_a, None).await.unwrap();
    let mut rx_a = node_a.subscribe();

    let id_b = DeviceIdentity::load_or_create(&dir_b.path().join("data")).unwrap();
    let tls_b = ArmadaTlsContext::new(&id_b).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();

    let mock_id = id_b.device_id.clone();
    let mock_fp = id_b.cert_fingerprint.clone();
    let mock_port = mock_addr.port();
    let srv_task = tokio::spawn(async move {
        let mut held_sockets = Vec::new();
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let tls_b = tls_b.clone();
            let mock_id = mock_id.clone();
            let mock_fp = mock_fp.clone();
            let mut stream = tls_b.acceptor.accept(tcp).await.unwrap();
            let mut kind = [0u8; 1];
            stream.read_exact(&mut kind).await.unwrap();
            if kind[0] == STREAM_CONTROL {
                write_control_message(
                    &mut stream,
                    &ControlMessage::Hello(HelloPayload {
                        device_id: mock_id.clone(),
                        device_name: "mock-rx".into(),
                        device_type: DeviceType::Android,
                        protocol_version: PROTOCOL_VERSION,
                        tcp_port: mock_port,
                        cert_fingerprint: mock_fp.clone(),
                        tailscale_ip: None,
                        capabilities: None,
                        form_factor: None,
                        relay_supported: None,
                        relay_enabled: None,
                        relayed_via: None,
                        prefer_this_route: None,
                    }),
                )
                .await
                .unwrap();
                let _ = read_control_message(&mut stream).await.unwrap();
                tokio::spawn(async move {
                    while let Ok(msg) = read_control_message(&mut stream).await {
                        match msg {
                            ControlMessage::PairRequest(_) => {
                                let _ = write_control_message(
                                    &mut stream,
                                    &ControlMessage::PairResponse(PairResponsePayload {
                                        accepted: true,
                                        reason: None,
                                    }),
                                )
                                .await;
                            }
                            ControlMessage::FileOffer(offer) => {
                                let _ = write_control_message(
                                    &mut stream,
                                    &ControlMessage::FileAccept(FileAcceptPayload {
                                        transfer_id: offer.transfer_id,
                                        accepted: true,
                                        auth_token: Some("mock-token".into()),
                                        reason: None,
                                    }),
                                )
                                .await;
                            }
                            _ => {}
                        }
                    }
                });
            } else if kind[0] == STREAM_DATA {
                let _header: DataStreamHeader = read_json_frame(&mut stream).await.unwrap();
                loop {
                    let mut len_buf = [0u8; 4];
                    stream.read_exact(&mut len_buf).await.unwrap();
                    let len = u32::from_be_bytes(len_buf) as usize;
                    if len == 0 {
                        break;
                    }
                    let mut buf = vec![0u8; len];
                    stream.read_exact(&mut buf).await.unwrap();
                }
                let _footer: DataStreamFooter = read_json_frame(&mut stream).await.unwrap();
                // Intentionally omit DataStreamAck and keep the socket open
                held_sockets.push(stream);
            }
        }
    });

    node_a.request_pair_by_address(mock_addr).await.unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::Paired { .. })
    })
    .await;

    let src_file = src_dir.path().join("payload.bin");
    std::fs::write(&src_file, vec![0x33u8; 512 * 1024]).unwrap();
    let snap = node_a.send_files(&id_b.device_id, vec![src_file]).await.unwrap();

    let failed = wait_for_event(&mut rx_a, Duration::from_secs(3), |e| {
        matches!(e, ArmadaEvent::TransferFailed { transfer } if transfer.transfer_id == snap.transfer_id)
    })
    .await;
    if let ArmadaEvent::TransferFailed { transfer } = failed {
        assert_eq!(transfer.status, TransferStatus::Failed);
    }
    let snaps = node_a.list_transfers().await;
    assert_eq!(
        snaps
            .iter()
            .find(|t| t.transfer_id == snap.transfer_id)
            .unwrap()
            .status,
        TransferStatus::Failed
    );

    srv_task.abort();
    node_a.shutdown().await;
}

#[test]
fn sweep_removes_only_stale_part_files() {
    let dir = tempfile::tempdir().unwrap();
    let stale = dir.path().join(".photo.jpg.c51f8a2a.68ea1aa77bfc4fb7abe29b9cda22319b.armada.part");
    let keep_a = dir.path().join("photo.jpg");
    let keep_b = dir.path().join("notes.armada.part"); // not a hidden armada temp file
    for p in [&stale, &keep_a, &keep_b] {
        std::fs::write(p, b"x").unwrap();
    }
    assert_eq!(armada_core::transfer::sweep_stale_part_files(dir.path()), 1);
    assert!(!stale.exists());
    assert!(keep_a.exists() && keep_b.exists());
}

async fn pair_nodes(node_a: &ArmadaNode, node_b: &ArmadaNode) {
    let mut rx_a = node_a.subscribe();
    let mut rx_b = node_b.subscribe();
    let info_a = node_a.local_info().await;
    let info_b = node_b.local_info().await;
    let b_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), info_b.tcp_port);

    let (_id, sas_a) = node_a.request_pair_by_address(b_addr).await.unwrap();
    let evt = wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { .. })
    })
    .await;
    if let ArmadaEvent::PairingRequested {
        verification_code, ..
    } = evt
    {
        assert_eq!(verification_code, sas_a);
    }
    node_b.approve_pair(&info_a.device_id).await.unwrap();

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::PeerStateChanged { device_id, state: ConnectionState::ConnectedAuthenticated }
            if device_id == &info_b.device_id
        )
    })
    .await;
    wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::PeerStateChanged { device_id, state: ConnectionState::ConnectedAuthenticated }
            if device_id == &info_a.device_id
        )
    })
    .await;
}

#[tokio::test]
async fn text_messages_send_receive_history_and_validation() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let node_b = ArmadaNode::start(test_config("node-b", dir_b.path()), None)
        .await
        .unwrap();
    let info_a = node_a.local_info().await;
    let info_b = node_b.local_info().await;

    // Unpaired send rejected locally
    assert!(node_a.send_message(&info_b.device_id, "blocked").await.is_err());

    pair_nodes(&node_a, &node_b).await;

    let mut rx_a = node_a.subscribe();
    let mut rx_b = node_b.subscribe();

    // Local validation rejects empty and > 16384 UTF-8 bytes
    assert!(node_a.send_message(&info_b.device_id, "").await.is_err());
    assert!(node_a
        .send_message(&info_b.device_id, &"x".repeat(MAX_TEXT_MESSAGE_BYTES + 1))
        .await
        .is_err());
    assert!(node_a.list_messages(None).await.is_empty());

    // Bidirectional UTF-8 messages
    let sent_a = node_a
        .send_message(&info_b.device_id, "hello \u{2603} from A")
        .await
        .unwrap();
    assert_eq!(sent_a.direction, MessageDirection::Outgoing);
    assert_eq!(sent_a.device_id, info_b.device_id);

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::MessageSent { message } if message.id == sent_a.id)
    })
    .await;
    wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::MessageReceived { message } if message.id == sent_a.id)
    })
    .await;

    let got_b = node_b.list_messages(Some(&info_a.device_id)).await;
    assert_eq!(got_b.len(), 1);
    assert_eq!(got_b[0].direction, MessageDirection::Incoming);
    assert_eq!(got_b[0].text, "hello \u{2603} from A");
    assert!(node_b.list_messages(Some("nobody")).await.is_empty());

    let sent_b = node_b
        .send_message(&info_a.device_id, "reply from B")
        .await
        .unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::MessageReceived { message } if message.id == sent_b.id)
    })
    .await;
    assert_eq!(node_a.list_messages(None).await.len(), 2);

    // Bounded history evicts oldest beyond 200
    for i in 1..=205 {
        node_a
            .send_message(&info_b.device_id, &format!("msg {i}"))
            .await
            .unwrap();
    }
    let hist_a = node_a.list_messages(None).await;
    assert_eq!(hist_a.len(), MAX_MESSAGE_HISTORY);
    assert_eq!(hist_a.last().unwrap().text, "msg 205");
    assert_eq!(hist_a.first().unwrap().text, "msg 6");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let h = node_b.list_messages(None).await;
            if h.last().map(|m| m.text.as_str()) == Some("msg 205") {
                assert_eq!(h.len(), MAX_MESSAGE_HISTORY);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    node_a.shutdown().await;
    node_b.shutdown().await;
}

#[tokio::test]
async fn invalid_incoming_text_message_is_dropped_without_closing_connection() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let mut rx_a = node_a.subscribe();
    let info_a = node_a.local_info().await;

    let id_b = DeviceIdentity::load_or_create(&dir_b.path().join("data")).unwrap();
    let tls_b = ArmadaTlsContext::new(&id_b).unwrap();
    let tcp = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        info_a.tcp_port,
    ))
    .await
    .unwrap();
    let mut ctrl = tls_b
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), tcp)
        .await
        .unwrap();
    ctrl.write_all(&[STREAM_CONTROL]).await.unwrap();
    write_control_message(
        &mut ctrl,
        &ControlMessage::Hello(HelloPayload {
            device_id: id_b.device_id.clone(),
            device_name: "raw-client".into(),
            device_type: DeviceType::Android,
            protocol_version: PROTOCOL_VERSION,
            tcp_port: 55557,
            cert_fingerprint: id_b.cert_fingerprint.clone(),
            tailscale_ip: None,
            capabilities: None,
            form_factor: None,
            relay_supported: None,
            relay_enabled: None,
            relayed_via: None,
            prefer_this_route: None,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        read_control_message(&mut ctrl).await.unwrap(),
        ControlMessage::Hello(_)
    ));

    let sas = compute_sas(&id_b.cert_fingerprint, &info_a.cert_fingerprint);
    write_control_message(
        &mut ctrl,
        &ControlMessage::PairRequest(PairRequestPayload {
            device_id: id_b.device_id.clone(),
            device_name: "raw-client".into(),
            device_type: DeviceType::Android,
            cert_fingerprint: id_b.cert_fingerprint.clone(),
            verification_code: sas,
        }),
    )
    .await
    .unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { .. })
    })
    .await;
    node_a.approve_pair(&id_b.device_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                read_control_message(&mut ctrl).await.unwrap(),
                ControlMessage::PairResponse(PairResponsePayload { accepted: true, .. })
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();

    // Send empty and oversized messages, then a valid message on the same stream
    write_control_message(
        &mut ctrl,
        &ControlMessage::TextMessage(TextMessagePayload {
            message_id: "bad-1".into(),
            text: "".into(),
        }),
    )
    .await
    .unwrap();
    write_control_message(
        &mut ctrl,
        &ControlMessage::TextMessage(TextMessagePayload {
            message_id: "bad-2".into(),
            text: "y".repeat(MAX_TEXT_MESSAGE_BYTES + 1),
        }),
    )
    .await
    .unwrap();
    write_control_message(
        &mut ctrl,
        &ControlMessage::TextMessage(TextMessagePayload {
            message_id: "good-1".into(),
            text: "still here".into(),
        }),
    )
    .await
    .unwrap();

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::MessageReceived { message } if message.id == "good-1")
    })
    .await;
    let msgs = node_a.list_messages(Some(&id_b.device_id)).await;
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].id, "good-1");
    assert_eq!(msgs[0].text, "still here");
    assert_eq!(
        node_a
            .list_peers()
            .await
            .into_iter()
            .find(|p| p.device_id == id_b.device_id)
            .unwrap()
            .state,
        ConnectionState::ConnectedAuthenticated
    );

    drop(ctrl);
    node_a.shutdown().await;
}

#[tokio::test]
async fn message_storage_modes_persist_across_restart_and_clear() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let md_dir = dir_a.path().join("custom_md");

    let mut cfg_a = test_config("node-a", dir_a.path());
    cfg_a.message_storage = MessageStorageMode::Database;
    cfg_a.markdown_dir = md_dir.clone();

    let node_a = ArmadaNode::start(cfg_a.clone(), None).await.unwrap();
    let node_b = ArmadaNode::start(test_config("node-b", dir_b.path()), None)
        .await
        .unwrap();
    let info_b = node_b.local_info().await;

    pair_nodes(&node_a, &node_b).await;

    let sent_db = node_a
        .send_message(&info_b.device_id, "persisted in sqlite")
        .await
        .unwrap();
    node_a.shutdown().await;

    // Restart node_a with Database mode and confirm history survived
    let node_a2 = ArmadaNode::start(cfg_a.clone(), None).await.unwrap();
    let loaded_db = node_a2.list_messages(None).await;
    assert_eq!(loaded_db.len(), 1);
    assert_eq!(loaded_db[0].id, sent_db.id);
    assert_eq!(loaded_db[0].text, "persisted in sqlite");

    // Reconnect node_b so node_a2 can send under Markdown mode
    let mut rx_a2 = node_a2.subscribe();
    wait_for_event(&mut rx_a2, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::PeerStateChanged { device_id, state: ConnectionState::ConnectedAuthenticated }
            if device_id == &info_b.device_id
        )
    })
    .await;

    // Switch at runtime to Markdown and confirm .md file created & survives restart
    node_a2
        .set_message_storage(MessageStorageMode::Markdown, Some(md_dir.clone()))
        .await
        .unwrap();
    assert!(node_a2.list_messages(None).await.is_empty());

    let sent_md = node_a2
        .send_message(&info_b.device_id, "persisted in markdown")
        .await
        .unwrap();
    node_a2.shutdown().await;

    let mut cfg_a_md = cfg_a;
    cfg_a_md.message_storage = MessageStorageMode::Markdown;
    let node_a3 = ArmadaNode::start(cfg_a_md, None).await.unwrap();
    let loaded_md = node_a3.list_messages(None).await;
    assert_eq!(loaded_md.len(), 1);
    assert_eq!(loaded_md[0].id, sent_md.id);
    assert_eq!(loaded_md[0].text, "persisted in markdown");

    node_a3.clear_messages().await.unwrap();
    assert!(node_a3.list_messages(None).await.is_empty());

    node_a3.shutdown().await;
    node_b.shutdown().await;
}

#[tokio::test]
async fn sms_protocol_round_trip_and_auth_gate() {
    let sample_msg = SmsMessage {
        id: "m1".into(),
        thread_key: "thread:42".into(),
        sender_name: "Alice".into(),
        sender_address: Some("+15551234567".into()),
        is_outgoing: false,
        body: "Hello bold!".into(),
        spans: vec![SmsStyleSpan {
            start: 6,
            end: 10,
            style: SmsStyleKind::Bold,
            url: None,
        }],
        attachments: vec![SmsAttachmentInfo {
            part_id: Some("p1".into()),
            mime_type: "image/png".into(),
            file_name: Some("pic.png".into()),
            size_bytes: Some(1024),
            thumbnail_base64: None,
        }],
        timestamp_ms: 1_700_000_000_000,
        transport: SmsTransport::Rcs,
    };
    let all_sms_msgs = vec![
        ControlMessage::SmsNotification(SmsNotificationPayload {
            notification_key: "nk1".into(),
            thread_key: "thread:42".into(),
            sender_name: "Alice".into(),
            sender_address: Some("+15551234567".into()),
            conversation_title: "Alice".into(),
            addresses: vec!["+15551234567".into()],
            is_group: false,
            body: "Hello bold!".into(),
            spans: sample_msg.spans.clone(),
            attachments: sample_msg.attachments.clone(),
            timestamp_ms: 1_700_000_000_000,
            transport: SmsTransport::Rcs,
            avatar_hash: Some("deadbeef".into()),
            avatar_png_base64: None,
            can_reply: true,
            reply_key: Some("rk1".into()),
            is_outgoing: false,
            silent: false,
            recent_messages: vec![sample_msg.clone()],
        }),
        ControlMessage::SmsNotificationDismissed(SmsNotificationDismissedPayload {
            notification_key: "nk1".into(),
            thread_key: Some("thread:42".into()),
        }),
        ControlMessage::SmsReply(SmsReplyPayload {
            request_id: "req1".into(),
            thread_key: "thread:42".into(),
            reply_key: Some("rk1".into()),
            addresses: vec!["+15551234567".into()],
            body: "Hi back!".into(),
        }),
        ControlMessage::SmsReplyResult(SmsReplyResultPayload {
            request_id: "req1".into(),
            thread_key: "thread:42".into(),
            ok: true,
            error: None,
            transport: Some(SmsTransport::Rcs),
            message: Some(sample_msg.clone()),
        }),
        ControlMessage::SmsConversationsRequest(SmsConversationsRequestPayload {
            request_id: "req2".into(),
            limit: 50,
        }),
        ControlMessage::SmsConversationsResponse(SmsConversationsResponsePayload {
            request_id: "req2".into(),
            conversations: vec![SmsConversationSummary {
                thread_key: "thread:42".into(),
                title: "Alice".into(),
                addresses: vec!["+15551234567".into()],
                is_group: false,
                last_message_preview: "Hello bold!".into(),
                last_timestamp_ms: 1_700_000_000_000,
                unread_count: 1,
                transport: SmsTransport::Rcs,
                avatar_hash: Some("deadbeef".into()),
                avatar_png_base64: None,
                can_reply: true,
                reply_key: Some("rk1".into()),
            }],
            has_sms_history_permission: true,
            has_send_sms_permission: true,
            has_notification_access: true,
        }),
        ControlMessage::SmsMessagesRequest(SmsMessagesRequestPayload {
            request_id: "req3".into(),
            thread_key: "thread:42".into(),
            limit: 50,
            before_ts_ms: None,
        }),
        ControlMessage::SmsMessagesResponse(SmsMessagesResponsePayload {
            request_id: "req3".into(),
            thread_key: "thread:42".into(),
            messages: vec![sample_msg],
            has_more: false,
        }),
    ];

    for msg in &all_sms_msgs {
        assert!(msg.requires_authentication());
        let mut buf = Vec::new();
        write_control_message(&mut buf, msg).await.unwrap();
        let mut cursor = &buf[..];
        let decoded = read_control_message(&mut cursor).await.unwrap();
        assert_eq!(msg, &decoded);
    }

    // Auth gate rejects sms_notification and sms_reply on unpaired connection
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let info_a = node_a.local_info().await;
    let id_b = DeviceIdentity::load_or_create(&dir_b.path().join("data")).unwrap();
    let tls_b = ArmadaTlsContext::new(&id_b).unwrap();
    let tcp = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        info_a.tcp_port,
    ))
    .await
    .unwrap();
    let mut stream = tls_b
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), tcp)
        .await
        .unwrap();
    stream.write_all(&[STREAM_CONTROL]).await.unwrap();
    write_control_message(
        &mut stream,
        &ControlMessage::Hello(HelloPayload {
            device_id: id_b.device_id.clone(),
            device_name: "raw-sms".into(),
            device_type: DeviceType::Android,
            protocol_version: PROTOCOL_VERSION,
            tcp_port: 55556,
            cert_fingerprint: id_b.cert_fingerprint.clone(),
            tailscale_ip: None,
            capabilities: None,
            form_factor: None,
            relay_supported: None,
            relay_enabled: None,
            relayed_via: None,
            prefer_this_route: None,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        read_control_message(&mut stream).await.unwrap(),
        ControlMessage::Hello(_)
    ));

    for msg in &all_sms_msgs {
        write_control_message(&mut stream, msg).await.unwrap();
        loop {
            match read_control_message(&mut stream).await.unwrap() {
                ControlMessage::Ping(_) => continue,
                ControlMessage::Error(e) => {
                    assert_eq!(e.code, "UNAUTHENTICATED");
                    break;
                }
                other => panic!("expected UNAUTHENTICATED, got {other:?}"),
            }
        }
    }
    node_a.shutdown().await;
}

#[tokio::test]
async fn stale_unpaired_udp_peer_evicted_after_timeout() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut cfg_a = test_config("node-a", dir_a.path());
    cfg_a.enable_udp = true;
    cfg_a.udp_port = 0;
    cfg_a.udp_broadcast_interval = Duration::from_secs(10);
    cfg_a.discovery_stale_timeout = Duration::from_millis(350);
    cfg_a.mdns_lost_grace = Duration::from_millis(100);

    let node_a = ArmadaNode::start(cfg_a, None).await.unwrap();
    let mut rx_a = node_a.subscribe();
    let info_a = node_a.local_info().await;
    let udp_a = info_a.udp_port.unwrap();

    let mut cfg_b = test_config("node-b", dir_b.path());
    cfg_b.enable_udp = true;
    cfg_b.udp_port = 0;
    cfg_b.udp_broadcast_interval = Duration::from_secs(10);
    cfg_b.udp_unicast_targets = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), udp_a)];

    let node_b = ArmadaNode::start(cfg_b, None).await.unwrap();
    let info_b = node_b.local_info().await;

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::DiscoveryFound { device_id, .. } if device_id == &info_b.device_id)
    })
    .await;
    assert!(node_a
        .list_peers()
        .await
        .iter()
        .any(|p| p.device_id == info_b.device_id));

    node_b.shutdown().await;
    drop(node_b);

    wait_for_event(&mut rx_a, Duration::from_secs(3), |e| {
        matches!(e, ArmadaEvent::DiscoveryLost { device_id, .. } if device_id == &info_b.device_id)
    })
    .await;
    assert!(node_a
        .list_peers()
        .await
        .iter()
        .all(|p| p.device_id != info_b.device_id));

    node_a.shutdown().await;
}

#[tokio::test]
async fn unpair_dead_peer_removes_it_from_peers() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let node_b = ArmadaNode::start(test_config("node-b", dir_b.path()), None)
        .await
        .unwrap();

    let mut rx_a = node_a.subscribe();
    let mut rx_b = node_b.subscribe();
    let info_a = node_a.local_info().await;
    let info_b = node_b.local_info().await;

    node_a
        .request_pair_by_address(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            info_b.tcp_port,
        ))
        .await
        .unwrap();
    wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { .. })
    })
    .await;
    node_b.approve_pair(&info_a.device_id).await.unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::Paired { .. })
    })
    .await;

    node_b.shutdown().await;
    drop(node_b);

    node_a.unpair_device(&info_b.device_id).await.unwrap();
    assert!(node_a.list_peers().await.is_empty());

    node_a.shutdown().await;
}

#[tokio::test]
async fn endpoint_takeover_evicts_stale_unpaired_peer_on_same_port() {
    let dir_a = TempDir::new().unwrap();
    let dir_b1 = TempDir::new().unwrap();
    let dir_b2 = TempDir::new().unwrap();

    let mut cfg_a = test_config("node-a", dir_a.path());
    cfg_a.enable_udp = true;
    cfg_a.udp_port = 0;
    cfg_a.udp_broadcast_interval = Duration::from_secs(10);
    cfg_a.discovery_stale_timeout = Duration::from_secs(60);

    let node_a = ArmadaNode::start(cfg_a, None).await.unwrap();
    let mut rx_a = node_a.subscribe();
    let info_a = node_a.local_info().await;
    let udp_a = info_a.udp_port.unwrap();

    let mut cfg_b1 = test_config("laughingman", dir_b1.path());
    cfg_b1.enable_udp = true;
    cfg_b1.udp_port = 0;
    cfg_b1.udp_broadcast_interval = Duration::from_secs(10);
    cfg_b1.udp_unicast_targets = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), udp_a)];

    let node_b1 = ArmadaNode::start(cfg_b1, None).await.unwrap();
    let info_b1 = node_b1.local_info().await;

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::DiscoveryFound { device_id, .. } if device_id == &info_b1.device_id)
    })
    .await;
    assert_eq!(node_a.list_peers().await.len(), 1);

    node_b1.shutdown().await;
    drop(node_b1);

    let mut node_b2 = None;
    for _ in 0..50 {
        let mut cfg_b2 = test_config("laughingman", dir_b2.path());
        cfg_b2.tcp_port = info_b1.tcp_port;
        cfg_b2.enable_udp = true;
        cfg_b2.udp_port = 0;
        cfg_b2.udp_broadcast_interval = Duration::from_secs(10);
        cfg_b2.udp_unicast_targets = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), udp_a)];
        match ArmadaNode::start(cfg_b2, None).await {
            Ok(n) => {
                node_b2 = Some(n);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    let node_b2 = node_b2.expect("node_b2 failed to bind same TCP port");
    let info_b2 = node_b2.local_info().await;
    assert_ne!(info_b1.device_id, info_b2.device_id);

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::DiscoveryLost { device_id, .. } if device_id == &info_b1.device_id)
    })
    .await;
    let peers = node_a.list_peers().await;
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].device_id, info_b2.device_id);

    node_a.shutdown().await;
    node_b2.shutdown().await;
}

#[test]
fn share_url_validation_and_title_normalization() {
    assert_eq!(
        validate_share_url("https://example.com/path?a=1&b=2#frag").unwrap(),
        "https://example.com/path?a=1&b=2#frag"
    );
    assert_eq!(
        validate_share_url("HTTP://Localhost:8080/test").unwrap(),
        "http://Localhost:8080/test"
    );
    assert_eq!(
        validate_share_url("HTTPS://192.168.1.50:51716/foo").unwrap(),
        "https://192.168.1.50:51716/foo"
    );
    assert_eq!(
        validate_share_url("https://[::1]:8443/v6").unwrap(),
        "https://[::1]:8443/v6"
    );
    assert_eq!(
        validate_share_url("https://en.wikipedia.org/wiki/Rust_(programming_language)").unwrap(),
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );

    // Rejected schemes, empty hosts, control chars, bad ports, oversized
    for bad in [
        "",
        "example.com",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "ftp://example.com/file",
        "mailto:user@example.com",
        "https://",
        "https:///path",
        "https://user@",
        "https://.",
        "https://..",
        "https://[::1",
        "https://[]/",
        "https://[zzzz]/",
        "https://example.com:0/foo",
        "https://example.com:99999/foo",
        "https://example.com:abc/foo",
        "https://example.com/has space",
        "https://example.com/\nnewline",
        "--help",
    ] {
        assert!(
            validate_share_url(bad).is_err(),
            "expected invalid URL to fail: {bad:?}"
        );
    }

    let max_url = format!(
        "https://example.com/{}",
        "a".repeat(MAX_SHARE_URL_BYTES - "https://example.com/".len())
    );
    assert_eq!(max_url.len(), MAX_SHARE_URL_BYTES);
    assert!(validate_share_url(&max_url).is_ok());
    let too_long = format!("{max_url}b");
    assert!(validate_share_url(&too_long).is_err());

    // Title normalization
    assert_eq!(normalize_share_title(None), None);
    assert_eq!(normalize_share_title(Some("   \t\n  ")), None);
    assert_eq!(
        normalize_share_title(Some("  Hello\n\tWorld \u{0007} ")),
        Some("Hello World".into())
    );
    let long_title = "x".repeat(MAX_SHARE_TITLE_CHARS + 50);
    let norm = normalize_share_title(Some(&long_title)).unwrap();
    assert_eq!(norm.chars().count(), MAX_SHARE_TITLE_CHARS);
}

#[tokio::test]
async fn share_url_roundtrip_and_invalid_wire_drop() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let node_b = ArmadaNode::start(test_config("node-b", dir_b.path()), None)
        .await
        .unwrap();
    let info_b = node_b.local_info().await;

    // Unpaired / non-existent peer fails
    assert!(node_a
        .share_url(&info_b.device_id, "https://example.com", None)
        .await
        .is_err());

    pair_nodes(&node_a, &node_b).await;

    // Local validation rejects invalid URLs
    assert!(node_a
        .share_url(&info_b.device_id, "file:///etc/passwd", None)
        .await
        .is_err());
    assert!(node_a
        .share_url(&info_b.device_id, "javascript:alert(1)", Some("bad"))
        .await
        .is_err());

    // Valid send A -> B with uppercase scheme and control chars in title
    let mut rx_a = node_a.subscribe();
    let mut rx_b = node_b.subscribe();
    let sent = node_a
        .share_url(
            &info_b.device_id,
            "HTTPS://Example.org/news?id=1",
            Some("Breaking\nNews"),
        )
        .await
        .unwrap();
    assert_eq!(sent.url, "https://Example.org/news?id=1");
    assert_eq!(sent.title.as_deref(), Some("Breaking News"));

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::UrlSent { share } if share.share_id == sent.share_id)
    })
    .await;

    let recv = wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::UrlShared { share } if share.share_id == sent.share_id)
    })
    .await;
    if let ArmadaEvent::UrlShared { share } = recv {
        assert_eq!(share.url, "https://Example.org/news?id=1");
        assert_eq!(share.title.as_deref(), Some("Breaking News"));
    }

    node_b.shutdown().await;
    node_a.shutdown().await;

    // Verify invalid ShareUrl from paired raw peer is dropped without closing connection
    let dir_srv = TempDir::new().unwrap();
    let dir_cli = TempDir::new().unwrap();
    let node_srv = ArmadaNode::start(test_config("srv", dir_srv.path()), None)
        .await
        .unwrap();
    let info_srv = node_srv.local_info().await;
    let id_cli = Arc::new(DeviceIdentity::load_or_create(&dir_cli.path().join("id")).unwrap());
    let tls_cli = ArmadaTlsContext::new(&id_cli).unwrap();

    let mut rx_srv = node_srv.subscribe();
    let tcp = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        info_srv.tcp_port,
    ))
    .await
    .unwrap();
    let mut ctrl = tls_cli
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), tcp)
        .await
        .unwrap();
    ctrl.write_all(&[STREAM_CONTROL]).await.unwrap();
    write_control_message(
        &mut ctrl,
        &ControlMessage::Hello(HelloPayload {
            device_id: id_cli.device_id.clone(),
            device_name: "raw-peer".into(),
            device_type: DeviceType::Android,
            protocol_version: PROTOCOL_VERSION,
            tcp_port: 55556,
            cert_fingerprint: id_cli.cert_fingerprint.clone(),
            tailscale_ip: None,
            capabilities: None,
            form_factor: None,
            relay_supported: None,
            relay_enabled: None,
            relayed_via: None,
            prefer_this_route: None,
        }),
    )
    .await
    .unwrap();
    let _ = read_control_message(&mut ctrl).await.unwrap();

    let sas = compute_sas(&id_cli.cert_fingerprint, &info_srv.cert_fingerprint);
    write_control_message(
        &mut ctrl,
        &ControlMessage::PairRequest(PairRequestPayload {
            device_id: id_cli.device_id.clone(),
            device_name: "raw-peer".into(),
            device_type: DeviceType::Android,
            cert_fingerprint: id_cli.cert_fingerprint.clone(),
            verification_code: sas,
        }),
    )
    .await
    .unwrap();
    wait_for_event(&mut rx_srv, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { .. })
    })
    .await;
    node_srv.approve_pair(&id_cli.device_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                read_control_message(&mut ctrl).await.unwrap(),
                ControlMessage::PairResponse(PairResponsePayload { accepted: true, .. })
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();

    write_control_message(
        &mut ctrl,
        &ControlMessage::ShareUrl(ShareUrlPayload {
            share_id: "bad-url-1".into(),
            url: "file:///etc/passwd".into(),
            title: None,
        }),
    )
    .await
    .unwrap();
    write_control_message(
        &mut ctrl,
        &ControlMessage::ShareUrl(ShareUrlPayload {
            share_id: "bad-url-2".into(),
            url: "javascript:alert(1)".into(),
            title: None,
        }),
    )
    .await
    .unwrap();
    write_control_message(
        &mut ctrl,
        &ControlMessage::ShareUrl(ShareUrlPayload {
            share_id: "good-url-1".into(),
            url: "https://example.org/ok".into(),
            title: Some("  OK  ".into()),
        }),
    )
    .await
    .unwrap();

    let good = wait_for_event(&mut rx_srv, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::UrlShared { share } if share.share_id == "good-url-1")
    })
    .await;
    if let ArmadaEvent::UrlShared { share } = good {
        assert_eq!(share.url, "https://example.org/ok");
        assert_eq!(share.title.as_deref(), Some("OK"));
    }

    drop(ctrl);
    node_srv.shutdown().await;
}

#[tokio::test]
async fn tailscale_hello_exchange_and_store_persistence() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut cfg_a = test_config("ts-a", dir_a.path());
    cfg_a.enable_tailscale = true;
    let mut cfg_b = test_config("ts-b", dir_b.path());
    cfg_b.enable_tailscale = true;

    let ip_a: IpAddr = "100.80.34.26".parse().unwrap();
    let ip_b: IpAddr = "100.73.237.55".parse().unwrap();
    let prov_a: Arc<dyn TailscaleProvider> = Arc::new(StaticTailscaleProvider::new(TailscaleSnapshot {
        available: true,
        self_ip: Some(ip_a),
        dns_name: Some("ts-a.ide-cherimoya.ts.net".into()),
        magic_dns_suffix: Some("ide-cherimoya.ts.net".into()),
        peers: vec![TailscalePeer {
            ip: ip_b,
            host_name: "ts-b".into(),
            dns_name: Some("ts-b.ide-cherimoya.ts.net".into()),
            os: None,
            online: true,
            active: false,
        }],
        probe_targets: Vec::new(),
    }));
    let prov_b: Arc<dyn TailscaleProvider> = Arc::new(StaticTailscaleProvider::new(TailscaleSnapshot {
        available: true,
        self_ip: Some(ip_b),
        ..Default::default()
    }));

    let node_a = ArmadaNode::start_with_providers(cfg_a, None, Some(prov_a))
        .await
        .unwrap();
    let node_b = ArmadaNode::start_with_providers(cfg_b, None, Some(prov_b))
        .await
        .unwrap();

    let info_a = node_a.local_info().await;
    let info_b = node_b.local_info().await;
    assert!(info_a.tailscale.enabled);
    assert!(info_a.tailscale.available);
    assert_eq!(info_a.tailscale.self_ip, Some(ip_a.to_string()));
    assert_eq!(info_a.tailscale.magic_dns_suffix.as_deref(), Some("ide-cherimoya.ts.net"));

    pair_nodes(&node_a, &node_b).await;

    let peers_a = node_a.list_peers().await;
    let peers_b = node_b.list_peers().await;
    let rec_b_on_a = peers_a.iter().find(|p| p.device_id == info_b.device_id).unwrap();
    let rec_a_on_b = peers_b.iter().find(|p| p.device_id == info_a.device_id).unwrap();
    assert_eq!(rec_b_on_a.active_transport, Some(ConnectionTransport::Lan));
    assert_eq!(rec_b_on_a.tailscale_address, Some(SocketAddr::new(ip_b, info_b.tcp_port)));
    assert_eq!(rec_a_on_b.tailscale_address, Some(SocketAddr::new(ip_a, info_a.tcp_port)));

    // Confirm persisted in paired_devices.json
    let store_a = armada_core::FilePairedDeviceStore::open(&dir_a.path().join("data")).unwrap();
    let stored_b = store_a.get(&info_b.device_id).unwrap();
    assert_eq!(stored_b.tailscale_address, Some(SocketAddr::new(ip_b, info_b.tcp_port)));

    node_a.shutdown().await;
    node_b.shutdown().await;
}

#[tokio::test]
async fn tailscale_static_provider_udp_probe_discovery_and_toggle() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut cfg_b = test_config("ts-udp-b", dir_b.path());
    cfg_b.enable_udp = true;
    cfg_b.enable_tailscale = true;
    cfg_b.udp_broadcast_interval = Duration::from_secs(60);
    let ip_b: IpAddr = "100.71.193.43".parse().unwrap();
    let prov_b: Arc<dyn TailscaleProvider> = Arc::new(StaticTailscaleProvider::new(TailscaleSnapshot {
        available: true,
        self_ip: Some(ip_b),
        ..Default::default()
    }));
    let node_b = ArmadaNode::start_with_providers(cfg_b, None, Some(prov_b))
        .await
        .unwrap();
    let info_b = node_b.local_info().await;
    let udp_b = info_b.udp_port.unwrap();

    let mut cfg_a = test_config("ts-udp-a", dir_a.path());
    cfg_a.enable_udp = true;
    cfg_a.enable_tailscale = true;
    cfg_a.udp_broadcast_interval = Duration::from_secs(60);
    cfg_a.tailscale_probe_interval = Duration::from_millis(120);
    cfg_a.tailscale_poll_interval = Duration::from_millis(120);

    let ip_a: IpAddr = "100.80.34.26".parse().unwrap();
    let prov_a_typed = Arc::new(StaticTailscaleProvider::new(TailscaleSnapshot::default()));
    let node_a = ArmadaNode::start_with_providers(
        cfg_a,
        None,
        Some(prov_a_typed.clone() as Arc<dyn TailscaleProvider>),
    )
    .await
    .unwrap();
    let mut rx_a = node_a.subscribe();

    // Bring Tailscale up dynamically on provider A with a probe target to B's loopback UDP port.
    prov_a_typed
        .set(TailscaleSnapshot {
            available: true,
            self_ip: Some(ip_a),
            magic_dns_suffix: Some("ide-cherimoya.ts.net".into()),
            probe_targets: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), udp_b)],
            ..Default::default()
        })
        .await;
    node_a.trigger_discovery();

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::TailscaleStatusChanged { status } if status.enabled && status.available && status.self_ip == Some(ip_a.to_string())
        )
    })
    .await;

    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::DiscoveryFound { device_id, source: DiscoverySource::Tailscale, .. }
            if device_id == &info_b.device_id
        )
    })
    .await;

    // Disable Tailscale at runtime -> emits TailscaleStatusChanged(enabled = false)
    node_a.set_tailscale_enabled(false).await;
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::TailscaleStatusChanged { status } if !status.enabled && !status.available && status.self_ip.is_none()
        )
    })
    .await;
    assert!(!node_a.tailscale_status().await.enabled);

    node_a.shutdown().await;
    node_b.shutdown().await;
}

#[tokio::test]
async fn tailscale_reconnect_prefers_lan_over_unreachable_tailscale() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut cfg_b = test_config("recon-b", dir_b.path());
    cfg_b.enable_tailscale = true;
    let fake_ts_b: IpAddr = "100.64.250.250".parse().unwrap();
    let prov_b: Arc<dyn TailscaleProvider> = Arc::new(StaticTailscaleProvider::new(TailscaleSnapshot {
        available: true,
        self_ip: Some(fake_ts_b),
        ..Default::default()
    }));
    let node_b = ArmadaNode::start_with_providers(cfg_b, None, Some(prov_b.clone()))
        .await
        .unwrap();
    let port_b = node_b.local_info().await.tcp_port;
    let id_b = node_b.local_info().await.device_id;

    let mut cfg_a = test_config("recon-a", dir_a.path());
    cfg_a.enable_tailscale = true;
    let node_a = ArmadaNode::start_with_providers(
        cfg_a.clone(),
        None,
        Some(Arc::new(armada_core::NoopTailscaleProvider)),
    )
    .await
    .unwrap();

    pair_nodes(&node_a, &node_b).await;
    node_a.shutdown().await;
    node_b.shutdown().await;
    drop(node_a);
    drop(node_b);

    // Restart node_b on the same LAN port and node_a; node_a should reconnect promptly over LAN
    // rather than stalling on unreachable 100.64.250.250.
    let mut cfg_b2 = test_config("recon-b", dir_b.path());
    cfg_b2.tcp_port = port_b;
    cfg_b2.enable_tailscale = true;
    let mut node_b2 = None;
    for attempt in 0..20 {
        match ArmadaNode::start_with_providers(cfg_b2.clone(), None, Some(prov_b.clone())).await {
            Ok(n) => {
                node_b2 = Some(n);
                break;
            }
            Err(_) if attempt < 19 => tokio::time::sleep(Duration::from_millis(25)).await,
            Err(e) => panic!("failed to restart node_b2 on port {port_b}: {e}"),
        }
    }
    let node_b2 = node_b2.unwrap();
    let node_a2 = ArmadaNode::start_with_providers(
        cfg_a,
        None,
        Some(Arc::new(armada_core::NoopTailscaleProvider)),
    )
    .await
    .unwrap();
    let mut rx_a2 = node_a2.subscribe();
    if !node_a2
        .list_peers()
        .await
        .iter()
        .any(|p| p.device_id == id_b && p.state == ConnectionState::ConnectedAuthenticated)
    {
        wait_for_event(&mut rx_a2, Duration::from_secs(5), |e| {
            matches!(
                e,
                ArmadaEvent::PeerStateChanged { device_id, state: ConnectionState::ConnectedAuthenticated }
                if device_id == &id_b
            )
        })
        .await;
    }
    let peer_b = node_a2
        .list_peers()
        .await
        .into_iter()
        .find(|p| p.device_id == id_b)
        .unwrap();
    assert_eq!(peer_b.active_transport, Some(ConnectionTransport::Lan));
    assert_eq!(peer_b.tailscale_address, Some(SocketAddr::new(fake_ts_b, port_b)));

    node_a2.shutdown().await;
    node_b2.shutdown().await;
}

#[tokio::test]
async fn capabilities_and_form_factor_discovery_persistence_and_live_update() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut cfg_a = test_config("laptop-a", dir_a.path());
    cfg_a.enable_udp = true;
    cfg_a.udp_broadcast_interval = Duration::from_secs(60);
    cfg_a.form_factor = Some(FormFactor::Laptop);
    cfg_a.capabilities = vec!["files".into(), "messages".into(), "share_url".into()];
    let node_a = ArmadaNode::start(cfg_a.clone(), None).await.unwrap();
    let mut rx_a = node_a.subscribe();
    let info_a = node_a.local_info().await;
    let udp_a = info_a.udp_port.unwrap();

    let mut cfg_b = test_config("tab-b", dir_b.path());
    cfg_b.device_type = DeviceType::Android;
    cfg_b.form_factor = Some(FormFactor::Tablet);
    cfg_b.capabilities = vec!["files".into(), "messages".into(), "share_url".into()];
    cfg_b.enable_udp = true;
    cfg_b.udp_broadcast_interval = Duration::from_secs(60);
    cfg_b.udp_unicast_targets = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), udp_a)];
    let node_b = ArmadaNode::start(cfg_b, None).await.unwrap();
    let info_b = node_b.local_info().await;

    let disc_evt = wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::DiscoveryFound { device_id, .. } if device_id == &info_b.device_id)
    })
    .await;
    match disc_evt {
        ArmadaEvent::DiscoveryFound {
            capabilities,
            form_factor,
            ..
        } => {
            assert_eq!(
                capabilities,
                Some(vec!["files".into(), "messages".into(), "share_url".into()])
            );
            assert_eq!(form_factor, Some(FormFactor::Tablet));
        }
        _ => unreachable!(),
    }

    pair_nodes(&node_a, &node_b).await;

    let b_on_a = node_a
        .list_peers()
        .await
        .into_iter()
        .find(|p| p.device_id == info_b.device_id)
        .unwrap();
    assert_eq!(b_on_a.form_factor, Some(FormFactor::Tablet));
    assert!(!b_on_a.supports_sms());

    // Live-update capabilities on B -> A updates runtime + store
    node_b
        .set_capabilities(vec![
            "files".into(),
            "messages".into(),
            "share_url".into(),
            "sms".into(),
        ])
        .await;
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(
            e,
            ArmadaEvent::CapabilitiesUpdated { device_id, capabilities, .. }
            if device_id == &info_b.device_id && capabilities.iter().any(|c| c == "sms")
        )
    })
    .await;
    let b_on_a_updated = node_a
        .list_peers()
        .await
        .into_iter()
        .find(|p| p.device_id == info_b.device_id)
        .unwrap();
    assert!(b_on_a_updated.supports_sms());

    // Restart node_a with node_b offline -> persisted capabilities & form_factor survive
    node_b.shutdown().await;
    node_a.shutdown().await;
    drop(node_b);
    drop(node_a);

    let mut cfg_a2 = test_config("laptop-a", dir_a.path());
    cfg_a2.enable_udp = false;
    let node_a2 = ArmadaNode::start(cfg_a2, None).await.unwrap();
    let b_persisted = node_a2
        .list_peers()
        .await
        .into_iter()
        .find(|p| p.device_id == info_b.device_id)
        .unwrap();
    assert_eq!(b_persisted.form_factor, Some(FormFactor::Tablet));
    assert!(b_persisted.supports_sms());
    node_a2.shutdown().await;
}

#[tokio::test]
async fn legacy_peer_without_capabilities_uses_fallback_and_receives_no_cap_updates() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let mut rx_a = node_a.subscribe();
    let info_a = node_a.local_info().await;

    let id_b = DeviceIdentity::load_or_create(&dir_b.path().join("data")).unwrap();
    let tls_b = ArmadaTlsContext::new(&id_b).unwrap();
    let tcp = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        info_a.tcp_port,
    ))
    .await
    .unwrap();
    let mut ctrl = tls_b
        .connector
        .connect(ArmadaTlsContext::dummy_server_name(), tcp)
        .await
        .unwrap();
    ctrl.write_all(&[STREAM_CONTROL]).await.unwrap();
    write_control_message(
        &mut ctrl,
        &ControlMessage::Hello(HelloPayload {
            device_id: id_b.device_id.clone(),
            device_name: "legacy-phone".into(),
            device_type: DeviceType::Android,
            protocol_version: PROTOCOL_VERSION,
            tcp_port: 55560,
            cert_fingerprint: id_b.cert_fingerprint.clone(),
            tailscale_ip: None,
            capabilities: None,
            form_factor: None,
            relay_supported: None,
            relay_enabled: None,
            relayed_via: None,
            prefer_this_route: None,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        read_control_message(&mut ctrl).await.unwrap(),
        ControlMessage::Hello(_)
    ));

    let sas = compute_sas(&id_b.cert_fingerprint, &info_a.cert_fingerprint);
    write_control_message(
        &mut ctrl,
        &ControlMessage::PairRequest(PairRequestPayload {
            device_id: id_b.device_id.clone(),
            device_name: "legacy-phone".into(),
            device_type: DeviceType::Android,
            cert_fingerprint: id_b.cert_fingerprint.clone(),
            verification_code: sas,
        }),
    )
    .await
    .unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { device_id, .. } if device_id == &id_b.device_id)
    })
    .await;
    node_a.approve_pair(&id_b.device_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                read_control_message(&mut ctrl).await.unwrap(),
                ControlMessage::PairResponse(PairResponsePayload { accepted: true, .. })
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();

    let legacy_peer = node_a
        .list_peers()
        .await
        .into_iter()
        .find(|p| p.device_id == id_b.device_id)
        .unwrap();
    assert_eq!(legacy_peer.capabilities, None);
    assert!(legacy_peer.supports_sms());

    // Changing local capabilities or relay settings must NOT emit CapabilitiesUpdated or RelayPeers to a legacy peer
    node_a.set_capabilities(vec!["files".into()]).await;
    node_a.set_allow_peer_relay(false).await;
    node_a.set_allow_peer_relay(true).await;
    write_control_message(
        &mut ctrl,
        &ControlMessage::Ping(PingPayload {
            seq: 99,
            sent_at_ms: 1234,
        }),
    )
    .await
    .unwrap();
    let mut got_pong = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !got_pong {
            match read_control_message(&mut ctrl).await.unwrap() {
                ControlMessage::CapabilitiesUpdated(_) => {
                    panic!("unexpected CapabilitiesUpdated sent to legacy peer");
                }
                ControlMessage::RelayPeers(_) => {
                    panic!("unexpected RelayPeers sent to legacy peer");
                }
                ControlMessage::Pong(p) if p.seq == 99 => {
                    got_pong = true;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(got_pong);

    node_a.shutdown().await;
}

async fn pair_nodes_directly(
    a: &ArmadaNode,
    rx_a: &mut tokio::sync::broadcast::Receiver<ArmadaEvent>,
    b: &ArmadaNode,
    rx_b: &mut tokio::sync::broadcast::Receiver<ArmadaEvent>,
) {
    let info_a = a.local_info().await;
    let info_b = b.local_info().await;
    let b_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), info_b.tcp_port);
    a.request_pair_by_address(b_addr).await.unwrap();
    wait_for_event(rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::PairingRequested { device_id, .. } if device_id == &info_a.device_id)
    })
    .await;
    b.approve_pair(&info_a.device_id).await.unwrap();
    wait_for_event(rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::Paired { device_id, .. } if device_id == &info_b.device_id)
    })
    .await;
    wait_for_event(rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::Paired { device_id, .. } if device_id == &info_a.device_id)
    })
    .await;
}

#[tokio::test]
async fn access_methods_crud_validation_and_persistence() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let node_a = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let mut rx_a = node_a.subscribe();
    let node_b = ArmadaNode::start(test_config("node-b", dir_b.path()), None)
        .await
        .unwrap();
    let mut rx_b = node_b.subscribe();
    let info_b = node_b.local_info().await;

    pair_nodes_directly(&node_a, &mut rx_a, &node_b, &mut rx_b).await;

    let mut cfg = node_a
        .get_peer_access_config(&info_b.device_id)
        .await
        .unwrap();
    cfg.access_methods = vec![
        armada_core::AccessMethod {
            id: "home-lan".into(),
            kind: armada_core::AccessMethodKind::Lan,
            label: Some("Home LAN".into()),
            address: Some(format!("127.0.0.1:{}", info_b.tcp_port)),
            relay_device_id: None,
            enabled: true,
        },
        armada_core::AccessMethod {
            id: "ts-addr".into(),
            kind: armada_core::AccessMethodKind::Tailscale,
            label: Some("Tailscale".into()),
            address: Some("100.80.34.26:51716".into()),
            relay_device_id: None,
            enabled: true,
        },
    ];
    cfg.preferred_access_method_id = Some("home-lan".into());
    let saved = node_a
        .update_peer_access_config(&info_b.device_id, cfg)
        .await
        .unwrap();
    assert_eq!(saved.access_methods.len(), 2);
    assert_eq!(saved.preferred_access_method_id.as_deref(), Some("home-lan"));

    // Invalid self-relay rejected
    let mut bad = saved.clone();
    bad.access_methods.push(armada_core::AccessMethod {
        id: "bad-relay".into(),
        kind: armada_core::AccessMethodKind::Relay,
        label: None,
        address: None,
        relay_device_id: Some(node_a.local_info().await.device_id),
        enabled: true,
    });
    assert!(node_a
        .update_peer_access_config(&info_b.device_id, bad)
        .await
        .is_err());

    node_a.shutdown().await;
    node_b.shutdown().await;

    // Restart node_a and verify access config persisted
    let node_a2 = ArmadaNode::start(test_config("node-a", dir_a.path()), None)
        .await
        .unwrap();
    let reloaded = node_a2
        .get_peer_access_config(&info_b.device_id)
        .await
        .unwrap();
    assert_eq!(reloaded.access_methods.len(), 2);
    assert_eq!(reloaded.preferred_access_method_id.as_deref(), Some("home-lan"));
    node_a2.shutdown().await;
}

#[tokio::test]
async fn peer_relay_e2e_discovery_messages_transfers_and_no_address_poisoning() {
    let dir_a = TempDir::new().unwrap();
    let dir_r = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let node_a = ArmadaNode::start(test_config("phone-a", dir_a.path()), None)
        .await
        .unwrap();
    let mut rx_a = node_a.subscribe();
    let node_r = ArmadaNode::start(test_config("laptop-r", dir_r.path()), None)
        .await
        .unwrap();
    let mut rx_r = node_r.subscribe();
    let node_b = ArmadaNode::start(test_config("geekom-b", dir_b.path()), None)
        .await
        .unwrap();
    let mut rx_b = node_b.subscribe();

    let info_a = node_a.local_info().await;
    let info_r = node_r.local_info().await;
    let info_b = node_b.local_info().await;

    // Pair A <-> R and R <-> B and A <-> B (then wipe A <-> B known addresses to simulate traveling!)
    pair_nodes_directly(&node_a, &mut rx_a, &node_r, &mut rx_r).await;
    pair_nodes_directly(&node_r, &mut rx_r, &node_b, &mut rx_b).await;
    pair_nodes_directly(&node_a, &mut rx_a, &node_b, &mut rx_b).await;

    node_a.shutdown().await;
    node_b.shutdown().await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Strip direct known_addresses between A and B in their paired stores so only relay R can connect them!
    let strip_known = |data_dir: &std::path::Path, target_id: &str| {
        let p = data_dir.join("data").join("paired_devices.json");
        let mut val: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        for dev in val["devices"].as_array_mut().unwrap() {
            if dev["device_id"].as_str() == Some(target_id) {
                dev["known_addresses"] = serde_json::json!([]);
                dev["tailscale_address"] = serde_json::Value::Null;
            }
        }
        std::fs::write(&p, serde_json::to_vec_pretty(&val).unwrap()).unwrap();
    };
    strip_known(dir_a.path(), &info_b.device_id);
    strip_known(dir_b.path(), &info_a.device_id);

    // Restart A and B; both reconnect to R, R advertises relay_peers, A auto-connects to B via R!
    let node_b = ArmadaNode::start(test_config("geekom-b", dir_b.path()), None)
        .await
        .unwrap();
    let mut rx_b = node_b.subscribe();
    let node_a = ArmadaNode::start(test_config("phone-a", dir_a.path()), None)
        .await
        .unwrap();
    let mut rx_a = node_a.subscribe();

    // Wait for A to connect authenticated to B via Relay R
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let peers = node_a.list_peers().await;
            if peers.iter().any(|p| {
                p.device_id == info_b.device_id
                    && p.state == ConnectionState::ConnectedAuthenticated
                    && p.active_transport == Some(ConnectionTransport::Relay)
                    && p.active_relay_device_id.as_deref() == Some(info_r.device_id.as_str())
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("A did not connect to B via relay R");

    // Verify B also sees A as Relayed and did NOT poison known_addresses with R's address
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let peers = node_b.list_peers().await;
            if peers.iter().any(|p| {
                p.device_id == info_a.device_id
                    && p.state == ConnectionState::ConnectedAuthenticated
                    && p.active_transport == Some(ConnectionTransport::Relay)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("B did not observe relayed connection from A");

    let peer_a_on_b = node_b
        .list_peers()
        .await
        .into_iter()
        .find(|p| p.device_id == info_a.device_id)
        .unwrap();
    assert!(
        peer_a_on_b.known_addresses.is_empty(),
        "relay must not poison target known_addresses: {:?}",
        peer_a_on_b.known_addresses
    );
    assert_eq!(peer_a_on_b.active_address, None);
    assert_eq!(
        peer_a_on_b.active_relay_device_id.as_deref(),
        Some(info_r.device_id.as_str())
    );

    // Bidirectional text messages through relay
    node_a.send_message(&info_b.device_id, "hello over relay").await.unwrap();
    wait_for_event(&mut rx_b, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::MessageReceived { message } if message.text == "hello over relay")
    })
    .await;
    node_b.send_message(&info_a.device_id, "reply over relay").await.unwrap();
    wait_for_event(&mut rx_a, Duration::from_secs(5), |e| {
        matches!(e, ArmadaEvent::MessageReceived { message } if message.text == "reply over relay")
    })
    .await;

    // Bidirectional file transfers (A -> B AND reverse B -> A!) with SHA-256 verification
    let payload: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
    let expected_sha = Sha256::digest(&payload);
    let src_a = dir_a.path().join("from_a.bin");
    std::fs::write(&src_a, &payload).unwrap();
    node_a.send_files(&info_b.device_id, vec![src_a]).await.unwrap();
    let done_b = wait_for_event(&mut rx_b, Duration::from_secs(10), |e| {
        matches!(e, ArmadaEvent::TransferCompleted { transfer } if transfer.direction == armada_core::TransferDirection::Incoming)
    })
    .await;
    if let ArmadaEvent::TransferCompleted { transfer } = done_b {
        let saved = transfer.items[0].local_path.as_ref().unwrap();
        assert_eq!(Sha256::digest(std::fs::read(saved).unwrap()), expected_sha);
    }

    let src_b = dir_b.path().join("from_b.bin");
    std::fs::write(&src_b, &payload).unwrap();
    node_b.send_files(&info_a.device_id, vec![src_b]).await.unwrap();
    let done_a = wait_for_event(&mut rx_a, Duration::from_secs(10), |e| {
        matches!(e, ArmadaEvent::TransferCompleted { transfer } if transfer.direction == armada_core::TransferDirection::Incoming)
    })
    .await;
    if let ArmadaEvent::TransferCompleted { transfer } = done_a {
        let saved = transfer.items[0].local_path.as_ref().unwrap();
        assert_eq!(Sha256::digest(std::fs::read(saved).unwrap()), expected_sha);
    }

    // Disabling allow_peer_relay on R immediately tears down relay tunnel & rejects new relay attempts
    node_r.set_allow_peer_relay(false).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let p = node_a
                .list_peers()
                .await
                .into_iter()
                .find(|p| p.device_id == info_b.device_id)
                .unwrap();
            if p.state != ConnectionState::ConnectedAuthenticated {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("relay tunnel was not torn down after disabling allow_peer_relay");

    let retry = node_a
        .connect_peer_via_route(
            &info_b.device_id,
            Some(&format!("relay:{}", info_r.device_id)),
        )
        .await;
    assert!(retry.is_err(), "relay should reject when disabled");

    // Re-enable relay, reconnect, then test unpairing A on R terminates relay
    node_r.set_allow_peer_relay(true).await;
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let p = node_a
                .list_peers()
                .await
                .into_iter()
                .find(|p| p.device_id == info_b.device_id)
                .unwrap();
            if p.state == ConnectionState::ConnectedAuthenticated {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("relay did not reconnect after re-enabling allow_peer_relay");

    node_r.unpair_device(&info_a.device_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let p = node_a
                .list_peers()
                .await
                .into_iter()
                .find(|p| p.device_id == info_b.device_id)
                .unwrap();
            if p.state != ConnectionState::ConnectedAuthenticated {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("relay tunnel was not torn down after unpairing caller on relay");

    node_a.shutdown().await;
    node_r.shutdown().await;
    node_b.shutdown().await;
}

#[tokio::test]
async fn relay_auto_upgrades_to_lan_and_pinned_route_suppresses_upgrade() {
    let dir_a = TempDir::new().unwrap();
    let dir_r = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut cfg_a = test_config("phone-a", dir_a.path());
    cfg_a.lan_upgrade_cooldown = Duration::from_millis(50);
    let node_a = ArmadaNode::start(cfg_a, None).await.unwrap();
    let mut rx_a = node_a.subscribe();
    let node_r = ArmadaNode::start(test_config("laptop-r", dir_r.path()), None)
        .await
        .unwrap();
    let mut rx_r = node_r.subscribe();
    let node_b = ArmadaNode::start(test_config("geekom-b", dir_b.path()), None)
        .await
        .unwrap();
    let mut rx_b = node_b.subscribe();

    let info_r = node_r.local_info().await;
    let info_b = node_b.local_info().await;

    pair_nodes_directly(&node_a, &mut rx_a, &node_r, &mut rx_r).await;
    pair_nodes_directly(&node_r, &mut rx_r, &node_b, &mut rx_b).await;
    pair_nodes_directly(&node_a, &mut rx_a, &node_b, &mut rx_b).await;

    // Explicit switch to relay with pinned preference
    let relay_route = format!("relay:{}", info_r.device_id);
    let mut access_cfg = node_a
        .get_peer_access_config(&info_b.device_id)
        .await
        .unwrap();
    access_cfg.preferred_access_method_id = Some(relay_route.clone());
    node_a
        .update_peer_access_config(&info_b.device_id, access_cfg.clone())
        .await
        .unwrap();

    // Wait until R advertises B to A
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let p = node_a
                .list_peers()
                .await
                .into_iter()
                .find(|p| p.device_id == info_b.device_id)
                .unwrap();
            if p.available_relay_peers.contains(&info_r.device_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();

    node_a
        .connect_peer_via_route(&info_b.device_id, Some(&relay_route))
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let p = node_a
                .list_peers()
                .await
                .into_iter()
                .find(|p| p.device_id == info_b.device_id)
                .unwrap();
            if p.active_transport == Some(ConnectionTransport::Relay) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("explicit switch to relay failed");

    // While pinned to relay, on_network_changed must NOT bounce back to LAN
    node_a.on_network_changed().await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let still_relay = node_a
        .list_peers()
        .await
        .into_iter()
        .find(|p| p.device_id == info_b.device_id)
        .unwrap();
    assert_eq!(still_relay.active_transport, Some(ConnectionTransport::Relay));

    // Switch preference back to Auto (None) -> on_network_changed upgrades Relay -> LAN
    access_cfg.preferred_access_method_id = None;
    node_a
        .update_peer_access_config(&info_b.device_id, access_cfg)
        .await
        .unwrap();
    node_a.on_network_changed().await;

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let p = node_a
                .list_peers()
                .await
                .into_iter()
                .find(|p| p.device_id == info_b.device_id)
                .unwrap();
            if p.active_transport == Some(ConnectionTransport::Lan) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("expected auto-upgrade from Relay to LAN after clearing pinned preference");

    node_a.shutdown().await;
    node_r.shutdown().await;
    node_b.shutdown().await;
}

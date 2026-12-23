use super::*;

// Serverbound `minecraft:brand` bodies recorded by `pumpkin-neoforge-client` from a
// vanilla client and a NeoForge 26.3 client.
#[test]
fn brand_decodes_recorded_bytes() {
    let vanilla = [0x07, 0x76, 0x61, 0x6e, 0x69, 0x6c, 0x6c, 0x61];
    assert_eq!(read_brand(&vanilla, false).unwrap(), "vanilla");
    let neoforge = [0x08, 0x6e, 0x65, 0x6f, 0x66, 0x6f, 0x72, 0x67, 0x65];
    assert_eq!(read_brand(&neoforge, false).unwrap(), "neoforge");
}

#[test]
fn brand_rejects_bytes_after_the_string() {
    let data = [0x07, 0x76, 0x61, 0x6e, 0x69, 0x6c, 0x6c, 0x61, 0x00];
    assert!(matches!(
        read_brand(&data, false),
        Err(ReadingError::TooLarge(_))
    ));
    // A payload of a joined packet can end with the padding of the last part.
    assert_eq!(read_brand(&data, true).unwrap(), "vanilla");
}

/// The address of the TCP accept and the one of a proxy header are IPv4 addresses again.
#[tokio::test]
async fn an_ipv4_mapped_address_becomes_ipv4() {
    use tokio::io::AsyncWriteExt as _;

    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let mut client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (stream, _) = listener.accept().await.unwrap();
    let mut connection = PendingConnection::new(
        stream,
        "[::ffff:192.0.2.1]:5".parse().unwrap(),
        1,
        crate::net::PacketRateLimiter::new(false, 0.0, 0.0),
        std::sync::Weak::new(),
    );
    assert_eq!(
        connection.address,
        "192.0.2.1:5".parse::<std::net::SocketAddr>().unwrap()
    );

    client
        .write_all(b"PROXY TCP6 ::ffff:192.0.2.7 ::1 1234 25565\r\n")
        .await
        .unwrap();
    assert!(connection.read_haproxy_header().await);
    assert_eq!(
        connection.address,
        "192.0.2.7:1234".parse::<std::net::SocketAddr>().unwrap()
    );
}

/// IP bans and `/ban-ip` act on the player's address, not on the proxy's.
#[tokio::test]
async fn bungeecord_gives_the_connection_the_forwarded_address() {
    let world = tempfile::tempdir().unwrap();
    let basic = pumpkin_config::BasicConfiguration {
        default_level_name: world.path().to_string_lossy().into_owned(),
        allow_nether: false,
        allow_end: false,
        ..Default::default()
    };
    let mut advanced = pumpkin_config::AdvancedConfiguration::default();
    advanced.update_checker.enabled = false;
    advanced.networking.java.online_mode = false;
    advanced.networking.java.compression.enabled = false;
    advanced.networking.bedrock.enabled = false;
    advanced.networking.bedrock.authentication.enabled = false;
    advanced.networking.proxy.enabled = true;
    advanced.networking.proxy.bungeecord.enabled = true;
    let server = Server::new(
        basic,
        advanced,
        pumpkin_config::TelemetryConfig::default(),
        crate::data::VanillaData::default(),
        Vec::new(),
    )
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let _client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (stream, address) = listener.accept().await.unwrap();
    let mut connection = PendingConnection::new(
        stream,
        address,
        1,
        crate::net::PacketRateLimiter::new(false, 0.0, 0.0),
        Arc::downgrade(&server),
    );
    connection.server_address =
        "localhost\x00::ffff:192.0.2.9\x0000000000000000000000000000000001".to_string();

    connection
        .handle_login_start(
            &server,
            pumpkin_protocol::java::server::login::SLoginStart {
                name: "Steve".into(),
                uuid: uuid::Uuid::nil(),
            },
        )
        .await;

    assert_eq!(connection.address.ip().to_string(), "192.0.2.9");
}

use bytes::Bytes;
use nexora::{adapter::Port, client::*, protocol::*, relay, store::*};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::time::timeout;

fn server_logs(root: &Path) -> std::io::Result<String> {
    let mut entries = String::new();
    for file in std::fs::read_dir(root.join("logs"))? {
        entries.push_str(&std::fs::read_to_string(file?.path())?);
    }
    Ok(entries)
}

fn frame(from: u8, to: u8, n: usize) -> Bytes {
    let mut p = vec![0u8; n];
    p[0] = 0x45;
    p[2..4].copy_from_slice(&(n as u16).to_be_bytes());
    p[8] = 64;
    p[9] = 17;
    p[12..20].copy_from_slice(&[10, 1, 0, from, 10, 1, 0, to]);
    p[24..26].copy_from_slice(&((n - 20) as u16).to_be_bytes());
    p.into()
}
#[test]
fn boundaries() {
    assert_eq!((MTU, DATAGRAM_HEADER, WIRE), (1280, 4, 1284));
    for n in [MTU - 1, MTU, MTU + 1] {
        let ip = frame(1, 2, n);
        assert_eq!(route(Subnet::default(), &ip).is_some(), n <= MTU);
        let data = data_packet(&ip);
        assert_eq!(data.len(), n + 4);
        assert_eq!(&data[..4], &[1, DATA, 0, 0]);
        assert_eq!(&data[4..], &ip[..]);
        assert_eq!(unpack(&data), (n <= MTU).then_some(Datagram::Data(&ip)));
    }
    for (k, v) in [
        (0, 0x65),
        (0, 0x46),
        (2, 0),
        (6, 32),
        (7, 1),
        (12, 11),
        (15, 0),
        (16, 8),
        (19, 0),
    ] {
        let mut p = frame(1, 2, MTU).to_vec();
        p[k] = v;
        assert!(route(Subnet::default(), &p).is_none(), "{k}");
    }
    assert!(address("[::1]:2304").is_err());
    assert_eq!(address("test.LAN").unwrap(), ("test.lan".into(), 2304));
    assert_eq!(
        address("  GAME.Example:5555  ").unwrap(),
        ("game.example".into(), 5555)
    );
    for invalid in [":2304", "host:0", "host:65536", "a b:2304", "HOST:12:34"] {
        assert!(address(invalid).is_err());
    }
}
#[test]
fn report_wire_format_and_limits() {
    for loss_tenths in [None, Some(0), Some(12), Some(1000)] {
        let report = Metrics {
            ms: 85,
            loss_tenths,
        };
        let bytes = report.encode(123);
        assert_eq!(bytes.len(), 18);
        assert_eq!(&bytes[..4], &[1, REPORT, 0, 0]);
        assert_eq!(&bytes[4..12], &123u64.to_be_bytes());
        assert_eq!(
            unpack(&bytes),
            Some(Datagram::Report {
                seq: 123,
                metrics: report
            })
        );
        assert!(unpack(&bytes[..bytes.len() - 1]).is_none());
    }
    assert!(Metrics::decode(&[0, 0, 0, 1, 3, 233]).is_none());
    let mut report = Metrics {
        ms: 0,
        loss_tenths: Some(1001),
    }
    .encode(1)
    .to_vec();
    assert!(unpack(&report).is_none());
    report.extend_from_slice(&[0, 0]);
    assert!(unpack(&report).is_none());
    assert!(unpack(&data_packet(&[0; 19])).is_none());
    let valid = data_packet(&frame(1, 2, 32));
    for (offset, invalid) in [(0, 2), (1, 3), (2, 1), (3, 1)] {
        let mut bytes = valid.to_vec();
        bytes[offset] = invalid;
        assert!(unpack(&bytes).is_none());
    }
}

#[test]
fn subnet_and_packet_boundaries() {
    for raw in [
        "10.0.0.0/7",
        "0.0.0.0/0",
        "10.1.0.1/24",
        "172.32.0.0/16",
        "192.168.1.0/31",
        "10.2.3.4/32",
        "192.168.1.0",
        "127.0.0.0/8",
        "::1/128",
    ] {
        assert!(raw.parse::<Subnet>().is_err(), "{raw}");
    }
    let subnet: Subnet = "172.16.8.0/23".parse().unwrap();
    assert_eq!(subnet.capacity(), 254);
    assert!(subnet.overlaps_route(0xac100902, 32));
    assert!(subnet.overlaps_route(0xac100000, 16));
    assert!(!subnet.overlaps_route(0xac100a00, 24));
    assert!(!subnet.overlaps_route(0, 0));
    let mut ip = frame(1, 2, 64).to_vec();
    ip[12..16].copy_from_slice(&[172, 16, 8, 1]);
    for (target, expected) in [
        ([172, 16, 8, 2], Some((1, 2))),
        ([172, 16, 9, 255], Some((1, 255))),
        ([255; 4], Some((1, 255))),
        ([172, 16, 8, 255], None),
        ([172, 16, 9, 2], None),
        ([10, 1, 0, 2], None),
    ] {
        ip[16..20].copy_from_slice(&target);
        assert_eq!(route(subnet, &ip), expected);
    }
}

struct User {
    events: async_channel::Receiver<Snapshot>,
    out: async_channel::Sender<(Instant, Bytes)>,
    input: async_channel::Receiver<Bytes>,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
}
impl User {
    fn join(dir: &Path, port: u16, name: &str, admin: &str) -> Self {
        Self::with_password(dir, port, name, admin, "")
    }
    fn with_password(dir: &Path, port: u16, name: &str, admin: &str, password: &str) -> Self {
        let (tx, events) = async_channel::bounded(1);
        let (out, rx) = async_channel::bounded(32);
        let (sender, input) = async_channel::bounded(32);
        let server =
            nexora::credentials::Credentials::new(&dir.join(name), &format!("127.0.0.1:{port}"))
                .unwrap();
        let opts = Options {
            server: Arc::new(server),
            name: name.into(),
            password: password.into(),
            admin: admin.into(),
        };
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run_with(
            Arc::new(opts),
            tx,
            cancel.clone(),
            Arc::new(move |subnet, ip| Ok(Port::memory(subnet, ip, rx.clone(), sender.clone()))),
        ));
        Self {
            events,
            out,
            input,
            cancel,
            task,
        }
    }
    async fn ready(&mut self, count: usize) -> Snapshot {
        timeout(Duration::from_secs(12), async {
            loop {
                match self.events.recv().await {
                    Ok(s) if !s.reconnecting && s.peers.len() == count => return s,
                    Ok(_) => continue,
                    Err(_) => panic!("client ended: {:?}", (&mut self.task).await),
                }
            }
        })
        .await
        .unwrap()
    }
    async fn stop(self) {
        self.cancel.cancel();
        self.task.await.unwrap().unwrap();
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opens 128 local QUIC connections and writes temporary device profiles"]
async fn full_room_broadcast_and_member_views() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let cfg = settings();
    let server = relay::start(dir.path(), cfg.clone())?;
    let port = server.local_addr()?.port();
    let mut users = Vec::new();
    for n in 0..128 {
        let key = if n % 64 == 0 {
            cfg.admin_key.as_str()
        } else {
            ""
        };
        users.push(User::join(dir.path(), port, &format!("guest{n}"), key));
        if users.len() % 16 == 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let mut order = Vec::new();
    let mut origin = 0;
    for (n, user) in users.iter_mut().enumerate() {
        let state = user.ready(128).await;
        let ids: Vec<_> = state.peers.iter().map(|p| p.ip).collect();
        if n == 0 {
            order = ids;
            origin = state.ip;
        } else {
            assert_eq!(order, ids);
        }
        assert_eq!(state.admin, n % 64 == 0);
        assert!(
            state
                .peers
                .iter()
                .all(|p| p.details.is_some() == state.admin)
        );
        assert!(
            state
                .peers
                .iter()
                .any(|p| p.ip == state.ip && p.name == format!("guest{n}"))
        );
    }
    let packet = frame(origin, 255, MTU);
    users[0].out.send((Instant::now(), packet.clone())).await?;
    for user in &users[1..] {
        assert_eq!(
            timeout(Duration::from_secs(3), user.input.recv()).await??,
            packet
        );
    }
    assert!(users[0].input.is_empty());
    for user in &users {
        user.cancel.cancel();
    }
    for user in users {
        user.task.await??;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_subnet_is_negotiated_and_routed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let subnet: Subnet = "192.168.50.128/25".parse()?;
    let cfg = Settings {
        subnet,
        ..settings()
    };
    save_config(root, &cfg)?;
    let server = relay::start(root, config(root)?)?;
    let port = server.local_addr()?.port();
    let mut a = User::join(root, port, "A", "");
    let first = a.ready(1).await;
    assert_eq!(first.subnet, subnet);
    assert_eq!(first.subnet.address(first.ip).to_string(), "192.168.50.129");
    let mut b = User::join(root, port, "B", "");
    let second = b.ready(2).await;
    assert_eq!(
        second.subnet.address(second.ip).to_string(),
        "192.168.50.130"
    );
    a.ready(2).await;
    a.out
        .send((Instant::now(), frame(1, 2, MTU)))
        .await
        .unwrap();
    for target in [[192, 168, 50, 130], [192, 168, 50, 255], [255; 4]] {
        let mut packet = frame(1, 2, MTU).to_vec();
        packet[12..16].copy_from_slice(&[192, 168, 50, 129]);
        packet[16..20].copy_from_slice(&target);
        a.out
            .send((Instant::now(), packet.clone().into()))
            .await
            .unwrap();
        assert_eq!(
            timeout(Duration::from_secs(3), b.input.recv()).await??,
            packet
        );
    }
    a.stop().await;
    b.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn moderation_and_privacy() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut cfg = settings();
    let server = relay::start(root, cfg.clone())?;
    cfg.listen.set_port(server.local_addr()?.port());
    let port = cfg.listen.port();
    let mut a = User::join(root, port, "host", &cfg.admin_key);
    a.ready(1).await;
    let mut b = User::join(root, port, "guest", "");
    let regular = b.ready(2).await;
    let admin = a.ready(2).await;
    assert!(regular.peers.iter().all(|p| p.details.is_none()));
    assert!(
        admin
            .peers
            .iter()
            .all(|p| p.details.unwrap().source.is_loopback())
    );
    let target = &admin.peers[1];
    let kick = Command {
        ip: target.ip,
        session: target.details.unwrap().session,
        action: Action::Kick,
    };
    let own = Command {
        ip: admin.peers[0].ip,
        session: admin.peers[0].details.unwrap().session,
        action: Action::Kick,
    };
    assert!(regular.moderate(own).await.unwrap_err().contains("权限"));
    assert!(admin.moderate(own).await.unwrap_err().contains("自己"));
    assert_eq!(admin.moderate(kick).await, Ok(()));
    assert!(
        timeout(Duration::from_secs(4), b.task)
            .await??
            .unwrap_err()
            .to_string()
            .contains("踢出")
    );
    a.ready(1).await;
    let mut b = User::join(root, port, "guest", "");
    b.ready(2).await;
    let admin = a.ready(2).await;
    let target = &admin.peers[1];
    assert!(admin.moderate(kick).await.unwrap_err().contains("重新登录"));
    let ban = Command {
        action: Action::Ban,
        ip: target.ip,
        session: target.details.unwrap().session,
    };
    assert_eq!(admin.moderate(ban).await, Ok(()));
    assert!(
        timeout(Duration::from_secs(4), b.task)
            .await??
            .unwrap_err()
            .to_string()
            .contains("封禁")
    );
    a.ready(1).await;
    let mut replacement = User::join(root, port, "replacement", "");
    assert_eq!(replacement.ready(2).await.ip, ban.ip);
    assert!(admin.moderate(ban).await.unwrap_err().contains("重新登录"));
    replacement.stop().await;
    a.stop().await;
    server.close(0u32.into(), b"shutdown");
    server.wait_idle().await;
    drop(server);
    let logs = server_logs(root)?;
    for event in [
        "服务器启动 Nexora Server UDP 127.0.0.1:",
        "登录 #1 用户=\"host\" IP=127.0.0.1 管理员=true",
        "登录 #2 用户=\"guest\" IP=127.0.0.1 管理员=false",
        "登录 #3 用户=\"guest\" IP=127.0.0.1 管理员=false",
        "登录 #4 用户=\"replacement\" IP=127.0.0.1 管理员=false",
        "管理请求被拒绝 #2 IP=127.0.0.1",
        "踢出 管理员 #1 用户=\"host\" IP=127.0.0.1 目标=#2",
        "封禁 管理员 #1 用户=\"host\" IP=127.0.0.1 目标=#3",
        "replacement 已断开",
        "服务器停止",
    ] {
        assert!(logs.contains(event), "{event}");
    }
    assert!(!logs.contains(&cfg.admin_key));
    assert!(!logs.contains("虚拟IP") && !logs.contains("离线 #"));
    let server = restart(root, cfg).await?;
    let denied = User::join(root, port, "guest", "");
    assert!(denied.task.await?.unwrap_err().to_string().contains("封禁"));
    let mut other = User::join(root, port, "other", "");
    assert_eq!(other.ready(1).await.ip, 1);
    other.stop().await;
    drop(server);
    Ok(())
}
// wait_idle waits for connections. The QUIC driver can still be releasing
// its UDP socket when a restart test rebinds the same port on Windows.
async fn restart(root: &Path, cfg: Settings) -> anyhow::Result<relay::Server> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match relay::start(root, cfg.clone()) {
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|err| err.kind() == std::io::ErrorKind::AddrInUse)
                    && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
            result => return result,
        }
    }
}
fn settings() -> Settings {
    Settings {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_and_address_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let server = relay::start(root, settings()).unwrap();
    let port = server.local_addr().unwrap().port();
    let mut a = User::join(root, port, "甲", "");
    assert_eq!(a.ready(1).await.ip, 1);
    let mut b = User::join(root, port, "乙", "");
    assert_eq!(b.ready(2).await.ip, 2);
    a.ready(2).await;
    for (origin, dest) in [(1, 2), (1, 255), (2, 1)] {
        let (s, r) = if origin == 1 { (&a, &b) } else { (&b, &a) };
        let p = frame(origin, dest, MTU);
        s.out.send((Instant::now(), p.clone())).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(2), r.input.recv())
                .await
                .unwrap()
                .unwrap(),
            p
        );
        assert!(s.input.is_empty());
    }
    a.out
        .send((Instant::now() - PACKET_TTL, frame(1, 2, 48)))
        .await
        .unwrap();
    a.out.send((Instant::now(), frame(9, 2, 48))).await.unwrap();
    assert!(
        timeout(Duration::from_millis(250), b.input.recv())
            .await
            .is_err()
    );
    b.stop().await;
    a.ready(1).await;
    let mut c = User::join(root, port, "丙", "");
    assert_eq!(c.ready(2).await.ip, 2);
    let mut again = User::join(root, port, "乙", "");
    assert_eq!(again.ready(3).await.ip, 3);
    a.stop().await;
    assert_eq!(again.ready(2).await.ip, 3);
    let mut d = User::join(root, port, "丁", "");
    let latest = d.ready(3).await;
    assert_eq!(latest.ip, 1);
    for view in [latest, again.ready(3).await] {
        let order: Vec<_> = view.peers.iter().map(|p| (p.name.as_str(), p.ip)).collect();
        assert_eq!(order, [("丙", 2), ("乙", 3), ("丁", 1)]);
    }
    let ip = frame(3, 1, MTU);
    again.out.send((Instant::now(), ip.clone())).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(2), d.input.recv())
            .await
            .unwrap()
            .unwrap(),
        ip
    );
    d.stop().await;
    c.stop().await;
    again.stop().await;
    server.close(0u32.into(), b"done");
    server.wait_idle().await;
}
#[tokio::test]
async fn solo_reports_keep_alive_and_echo_only_changes() -> anyhow::Result<()> {
    use MemberChange::{Latency, Loss};
    use nexora::transport;

    // Use fixed values instead of relying on loopback RTT staying constant.
    let root = tempfile::tempdir()?;
    let server = relay::start(root.path(), settings())?;
    let std::net::SocketAddr::V4(addr) = server.local_addr()? else {
        unreachable!()
    };
    let (_ep, conn) = transport::dial(addr, &root.path().join("solo")).await?;
    let (mut tx, mut rx) = conn.open_bi().await?;
    send(&mut tx, HELLO, 1, &()).await?;
    let offer: Offer = recv(&mut rx).await?.parse(OFFER, 1)?;
    let auth = Auth {
        net: offer.net,
        device: [1; 16],
        token: [2; 32],
        name: "solo",
        password: "",
        admin: "",
    };
    send(&mut tx, JOIN, 2, &auth).await?;
    let grant: Grant = recv(&mut rx).await?.parse(ACCEPT, 2)?;
    transport::check_mtu(&conn).await?;
    send(&mut tx, READY, 3, &grant.sid).await?;
    let peers: Vec<Peer> = recv(&mut rx).await?.parse(ONLINE, 3)?;
    assert_eq!(peers.len(), 1);

    let ip = grant.ip;
    let sample = Metrics {
        ms: 31,
        loss_tenths: Some(0),
    };
    let limit = Duration::from_secs(3);
    conn.send_datagram(sample.encode(1))?;
    let first: Vec<MemberChange> = timeout(limit, recv(&mut rx))
        .await??
        .parse(MEMBER_DELTA, 0)?;
    assert_eq!(first, [Latency(ip, 31), Loss(ip, Some(0))]);

    // Cross the 10s idle timeout. A delayed older sample must stay ignored
    // even when all newer reports carried the same values.
    for seq in 2..=14 {
        conn.send_datagram(sample.encode(seq))?;
        if seq == 8 {
            conn.send_datagram(Metrics { ms: 90, ..sample }.encode(5))?;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    conn.send_datagram(
        Metrics {
            loss_tenths: Some(10),
            ..sample
        }
        .encode(15),
    )?;
    let next: Vec<MemberChange> = timeout(limit, recv(&mut rx))
        .await??
        .parse(MEMBER_DELTA, 0)?;
    assert_eq!(next, [Loss(ip, Some(10))]);

    // A protocol error after login must identify this session before the leave notice.
    send(&mut tx, HELLO, 4, &()).await?;
    timeout(limit, conn.closed()).await?;
    drop(server);
    let logs = server_logs(root.path())?;
    let (_, after) = logs
        .split_once("异常断开 #1 IP=127.0.0.1 原因=控制消息顺序错误")
        .unwrap_or_else(|| panic!("{logs}"));
    assert!(after.contains("solo 已断开"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_clients_exchange_reports_without_game_traffic() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = relay::start(root.path(), settings())?;
    let port = server.local_addr()?.port();
    let mut a = User::join(root.path(), port, "A", "");
    a.ready(1).await;
    let mut b = User::join(root.path(), port, "B", "");
    let first_b = b.ready(2).await;
    let first_a = a.ready(2).await;

    // Wait past both reconnect thresholds even if the UI goes quiet.
    async fn check(
        user: &User,
        own: &str,
        other: &str,
        mut snapshot: Snapshot,
    ) -> anyhow::Result<()> {
        let start = tokio::time::Instant::now();
        let mut saw_both = false;
        loop {
            assert!(!snapshot.reconnecting);
            assert_eq!(
                (snapshot.sent, snapshot.received, snapshot.up, snapshot.down),
                (0, 0, 0, 0)
            );
            assert_eq!(snapshot.peers.len(), 2);
            assert_eq!(snapshot.peers[0].name, "A");
            assert_eq!(snapshot.peers[1].name, "B");
            for peer in snapshot.peers.iter() {
                assert_eq!(peer.name, if peer.ip == snapshot.ip { own } else { other });
            }
            saw_both |= snapshot
                .peers
                .iter()
                .all(|p| p.ms.is_some() && p.loss_tenths.is_some());
            snapshot = tokio::select! {
                next = user.events.recv() => next?,
                _ = tokio::time::sleep_until(start + Duration::from_secs(5)), if !saw_both => anyhow::bail!("missing idle reports"),
                _ = tokio::time::sleep_until(start + Duration::from_secs(13)) => break,
            };
        }
        assert!(saw_both && user.input.is_empty() && !user.task.is_finished());
        Ok(())
    }
    timeout(Duration::from_secs(17), async {
        tokio::try_join!(check(&a, "A", "B", first_a), check(&b, "B", "A", first_b))
    })
    .await??;
    let packet = frame(1, 2, 64);
    a.out.send((Instant::now(), packet.clone())).await?;
    assert_eq!(
        timeout(Duration::from_secs(3), b.input.recv()).await??,
        packet
    );
    a.stop().await;
    b.stop().await;
    Ok(())
}

// A local UDP hop shared by loss and MTU tests. Each test chooses which
// datagrams to discard without changing the QUIC endpoints.
async fn udp_proxy(
    server: std::net::SocketAddr,
    mut discard: impl FnMut(bool, usize) -> bool + Send + 'static,
) -> anyhow::Result<(u16, tokio::task::JoinHandle<()>)> {
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let port = socket.local_addr()?.port();
    let proxy = tokio::spawn(async move {
        let mut client = None;
        let mut buf = [0; 2048];
        loop {
            let (n, src) = socket.recv_from(&mut buf).await.unwrap();
            let outbound = src != server;
            let dst = if outbound {
                client = Some(src);
                server
            } else if let Some(addr) = client {
                addr
            } else {
                continue;
            };
            if !discard(outbound, n) {
                socket.send_to(&buf[..n], dst).await.unwrap();
            }
        }
    });
    Ok((port, proxy))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uplink_loss_is_reported_on_the_sending_member_only() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = relay::start(root.path(), settings())?;
    let addr = server.local_addr()?;
    let mut count = 0u32;
    let (port, proxy) = udp_proxy(addr, move |outbound, n| {
        if !outbound || !(700..1000).contains(&n) {
            return false;
        }
        count += 1;
        count.is_multiple_of(6)
    })
    .await?;
    let mut a = User::join(root.path(), port, "sender", "");
    a.ready(1).await;
    let mut b = User::join(root.path(), addr.port(), "observer", "");
    b.ready(2).await;
    a.ready(2).await;
    // Use an unoccupied destination to keep the observer's virtual adapter idle.
    for _ in 0..60 {
        a.out.send((Instant::now(), frame(1, 3, 700))).await?;
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    timeout(Duration::from_secs(6), async {
        loop {
            let s = b.events.recv().await.unwrap();
            assert!(!s.reconnecting);
            if s.peers[0].loss_tenths.is_some_and(|loss| loss > 0)
                && s.peers[1].loss_tenths == Some(0)
            {
                assert_eq!(s.peers[0].name, "sender");
                assert_eq!(s.peers[1].ip, s.ip);
                break;
            }
        }
    })
    .await?;
    assert!(b.input.is_empty());
    a.stop().await;
    b.stop().await;
    proxy.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_mtu_over_constrained_path() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = relay::start(root.path(), settings())?;
    let addr = server.local_addr()?;
    // The outer UDP payload includes QUIC overhead as well as the inner packet.
    let (port, proxy) = udp_proxy(addr, |_, n| n > 1360).await?;
    let mut a = User::join(root.path(), port, "narrow", "");
    a.ready(1).await;
    let mut b = User::join(root.path(), addr.port(), "direct", "");
    b.ready(2).await;
    a.ready(2).await;
    for (src, dst, from, to) in [(&a, &b, 1, 2), (&b, &a, 2, 1), (&a, &b, 1, 255)] {
        let ip = frame(from, to, MTU);
        src.out.send((Instant::now(), ip.clone())).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(3), dst.input.recv()).await??,
            ip
        );
    }
    a.stop().await;
    b.stop().await;
    proxy.abort();
    Ok(())
}

#[tokio::test]
async fn outer_udp_limit_of_1280_rejects_login_without_a_log_number() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = relay::start(root.path(), settings())?;
    // Limit server-to-client probes only so the server is the side reporting the failure.
    let (port, proxy) =
        udp_proxy(server.local_addr()?, |outbound, n| !outbound && n > 1280).await?;
    let user = User::join(root.path(), port, "narrow", "");
    assert!(timeout(Duration::from_secs(12), user.task).await??.is_err());
    proxy.abort();
    drop(server);
    let logs = server_logs(root.path())?;
    assert!(
        logs.contains(
            "异常断开 IP=127.0.0.1 原因=路径 MTU 不足，内层 1280 字节需要 QUIC 数据报 1284 字节"
        ),
        "{logs}"
    );
    assert!(!logs.contains("登录 #"));
    Ok(())
}

#[tokio::test]
async fn remembered_admin_key_rejoins_and_forgetting_removes_privileges() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path();
    let cfg = settings();
    let server = relay::start(base, cfg.clone())?;
    let addr = server.local_addr()?;
    let saved = nexora::credentials::Credentials::new(&base.join("owner"), &addr.to_string())?;
    let key = saved.admin();
    let mut owner = User::join(base, addr.port(), "owner", &cfg.admin_key);
    let first = owner.ready(1).await;
    assert!(first.admin);
    key.remember(&cfg.admin_key)?;
    owner.stop().await;
    let mut again = User::join(base, addr.port(), "owner", &key.recall()?);
    let second = again.ready(1).await;
    assert!(second.admin && second.peers[0].details.is_some());
    again.stop().await;
    key.forget()?;
    let mut regular = User::join(base, addr.port(), "owner", &key.recall()?);
    let third = regular.ready(1).await;
    assert!(!third.admin && third.peers[0].details.is_none());
    regular.stop().await;
    drop(server);
    Ok(())
}

#[tokio::test]
async fn password_is_required_before_registration_and_on_rejoin() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let cfg = Settings {
        password: " 一起玩 ".into(),
        ..settings()
    };
    let server = relay::start(root, cfg.clone())?;
    let port = server.local_addr()?.port();
    for (key, password) in [("", ""), (cfg.admin_key.as_str(), "wrong-value")] {
        let u = User::with_password(root, port, "visitor", key, password);
        assert!(
            u.task
                .await?
                .unwrap_err()
                .to_string()
                .contains("服务器密码错误")
        );
    }
    let data: serde_json::Value = json(&root.join("networks/default.json"))?.unwrap();
    assert!(data["members"].as_array().unwrap().is_empty());
    let mut a = User::with_password(root, port, "visitor", "", &cfg.password);
    assert!(!a.ready(1).await.admin);
    let mut admin = User::with_password(root, port, "owner", &cfg.admin_key, &cfg.password);
    let s = admin.ready(2).await;
    assert!(s.admin);
    assert_eq!(s.peers[0].name, "visitor");
    assert_eq!(s.peers[1].ip, s.ip);
    a.stop().await;
    admin.ready(1).await;
    let u = User::join(root, port, "visitor", "");
    assert!(
        u.task
            .await?
            .unwrap_err()
            .to_string()
            .contains("服务器密码错误")
    );
    admin.stop().await;
    drop(server);
    let log = server_logs(root)?;
    assert!(!log.contains("wrong-value") && !log.contains(&cfg.password));
    assert!(!log.contains("登录被拒绝") && !log.contains("临时封禁"));
    Ok(())
}

#[tokio::test]
async fn admin_and_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut cfg = settings();
    cfg.max_members = 1;
    let server = relay::start(root, cfg.clone()).unwrap();
    let port = server.local_addr().unwrap().port();
    let bad = User::join(root, port, "guest", "bad");
    assert!(
        bad.task
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("登录被拒绝")
    );
    let mut admin = User::join(root, port, "host", &cfg.admin_key);
    assert!(admin.ready(1).await.admin);
    for key in ["", cfg.admin_key.as_str()] {
        let x = User::join(root, port, "guest", key);
        assert!(
            x.task
                .await
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("上限")
        );
    }
    admin.stop().await;
    let mut guest = User::join(root, port, "guest", "");
    assert_eq!(guest.ready(1).await.ip, 1);
    let data: serde_json::Value = json(&root.join("networks/default.json")).unwrap().unwrap();
    let devices = data["members"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|m| m.get("ip").is_none()));
    guest.stop().await;
    server.close(0u32.into(), b"done");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_after_restart_and_reject_substitution() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let srv = root.join("server");
    let mut cfg = settings();
    let first = relay::start(&srv, cfg.clone()).unwrap();
    cfg.listen.set_port(first.local_addr().unwrap().port());
    let mut a = User::join(root, cfg.listen.port(), "owner", "");
    let ip = a.ready(1).await.ip;
    first.close(0u32.into(), b"restart");
    first.wait_idle().await;
    drop(first);
    timeout(Duration::from_secs(3), async {
        loop {
            let state = a.events.recv().await.unwrap();
            if state.reconnecting {
                assert_eq!((state.up, state.down), (0, 0));
                assert!(
                    state
                        .peers
                        .iter()
                        .all(|p| p.ms.is_none() && p.loss_tenths.is_none())
                );
                break;
            }
        }
    })
    .await
    .unwrap();
    let second = restart(&srv, cfg.clone()).await.unwrap();
    assert_eq!(a.ready(1).await.ip, ip);
    second.close(0u32.into(), b"changed");
    second.wait_idle().await;
    drop(second);
    let replacement = restart(&root.join("other"), cfg).await.unwrap();
    let err = timeout(Duration::from_secs(10), a.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("身份已变化"), "{err}");
    replacement.close(0u32.into(), b"end");
}
#[tokio::test]
async fn replacement_is_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let server = relay::start(root, settings()).unwrap();
    let port = server.local_addr().unwrap().port();
    let mut first = User::join(root, port, "first", "");
    first.ready(1).await;
    let mut a = User::join(root, port, "device", "");
    assert_eq!(a.ready(2).await.ip, 2);
    first.stop().await;
    assert_eq!(a.ready(1).await.ip, 2);
    let mut b = User::join(root, port, "device", "");
    assert_eq!(b.ready(1).await.ip, 1);
    let result = timeout(Duration::from_secs(3), a.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(result.to_string().contains("其他位置"), "{result}");
    let mut other = User::join(root, port, "other", "");
    other.ready(2).await;
    b.out.send((Instant::now(), frame(1, 2, 64))).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(2), other.input.recv())
            .await
            .unwrap()
            .unwrap(),
        frame(1, 2, 64)
    );
    b.stop().await;
    other.stop().await;
    server.close(0u32.into(), b"end");
}
#[test]
fn server_settings() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("config.toml");
    let fresh: Settings = config(d.path()).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let table = text.parse::<toml::Table>().unwrap();
    assert_eq!(table.len(), 5);
    assert_eq!(table["password"].as_str(), Some(""));
    assert_eq!(table["subnet"].as_str(), Some("10.1.0.0/24"));
    assert_eq!(table["max_members"].as_integer(), Some(128));
    assert_eq!(table["listen"].as_str(), Some("0.0.0.0:2304"));
    assert_eq!(table["admin_key"].as_str(), Some(fresh.admin_key.as_str()));

    assert_eq!(
        config::<Settings>(d.path()).unwrap().admin_key,
        fresh.admin_key
    );
}

#[test]
fn invalid_config_does_not_echo_credentials_in_errors() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::write(
        root.path().join("config.toml"),
        "max_members = 128\npassword = unquoted_secret\n",
    )?;
    let error = config::<Settings>(root.path()).err().unwrap();
    let message = format!("{error:#}");
    assert!(message.contains("第 2 行"));
    assert!(!message.contains("unquoted_secret"));
    Ok(())
}

#[test]
fn invalid_settings_are_rejected_without_rewriting() {
    fn check<T: serde::Serialize + serde::de::DeserializeOwned + Default>(field: &str) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut table = toml::Table::try_from(T::default()).unwrap();
        let extra = toml::to_string(&table).unwrap();
        table.remove(field).unwrap();
        for invalid in [
            format!("{extra}\nunknown_setting = true\n"),
            toml::to_string(&table).unwrap(),
        ] {
            std::fs::write(&path, &invalid).unwrap();
            assert!(config::<T>(dir.path()).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        }
    }
    check::<Settings>("admin_key");
    check::<Preferences>("nickname");
}

#[test]
fn preferences_skip_unchanged_writes_and_retry_failures() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("config.toml");
    let mut saved: Preferences = config(dir.path())?;
    let mut prefs = saved.clone();
    let original = format!("# keep this comment\n{}", std::fs::read_to_string(&path)?);
    std::fs::write(&path, &original)?;
    prefs.save_if_changed(dir.path(), &mut saved)?;
    assert_eq!(std::fs::read_to_string(&path)?, original);
    prefs.nickname = "guest".into();
    prefs.width = 600;
    // A failed write must not advance the saved baseline.
    assert!(prefs.save_if_changed(&path, &mut saved).is_err());
    assert!(saved != prefs);
    prefs.save_if_changed(dir.path(), &mut saved)?;
    assert!(config::<Preferences>(dir.path())? == prefs && saved == prefs);
    let unchanged = format!("# unchanged\n{}", std::fs::read_to_string(&path)?);
    std::fs::write(&path, &unchanged)?;
    prefs.save_if_changed(dir.path(), &mut saved)?;
    assert_eq!(std::fs::read_to_string(&path)?, unchanged);
    Ok(())
}

#[test]
fn settings_and_lock() {
    let d = tempfile::tempdir().unwrap();
    let guard = lock(d.path()).unwrap();
    assert!(lock(d.path()).is_err());
    let mut p: Preferences = config(d.path()).unwrap();
    assert_eq!((p.width, p.height), (400, 600));
    p.nickname = "测试".into();
    save_config(d.path(), &p).unwrap();
    assert_eq!(config::<Preferences>(d.path()).unwrap().nickname, "测试");
    drop(guard);
    assert!(lock(d.path()).is_ok())
}

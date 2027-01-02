use crate::{adapter::Port, credentials::Credentials, packets, protocol::*, store::*, transport};
use anyhow::{Context, Result, bail, ensure};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};
pub use tokio_util::sync::CancellationToken;

pub struct Options {
    pub server: Arc<Credentials>,
    pub name: String,
    pub password: String,
    pub admin: String,
}
#[derive(Debug)]
struct Rejected(String);
impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "登录被拒绝：{}", self.0)
    }
}
impl std::error::Error for Rejected {}
struct Request {
    cmd: Command,
    reply: tokio::sync::oneshot::Sender<Result<(), String>>,
}
// Snapshot clones share both join order and rows. Split the last octet into
// two nibbles so a single update copies at most two pages of 16 pointers.
type Page = [Option<Arc<Peer>>; 16];
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Members {
    order: Arc<Vec<u8>>,
    pages: Arc<[Arc<Page>; 16]>,
}

impl Members {
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
    pub fn shares_order(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.order, &other.order)
    }

    pub fn by_ip(&self, ip: u8) -> Option<&Peer> {
        self.pages[usize::from(ip >> 4)][usize::from(ip & 15)].as_deref()
    }
    pub fn get(&self, index: usize) -> Option<&Peer> {
        self.by_ip(*self.order.get(index)?)
    }
    pub fn iter(&self) -> impl Iterator<Item = &Peer> {
        self.order.iter().map(|&ip| self.by_ip(ip).unwrap())
    }
    fn slot(&mut self, ip: u8) -> &mut Option<Arc<Peer>> {
        let page = &mut Arc::make_mut(&mut self.pages)[usize::from(ip >> 4)];
        &mut Arc::make_mut(page)[usize::from(ip & 15)]
    }
    fn edit(&mut self, ip: u8) -> &mut Peer {
        Arc::make_mut(self.slot(ip).as_mut().unwrap())
    }
    fn insert(&mut self, peer: Peer) {
        let ip = peer.ip;
        if self.slot(ip).replace(Arc::new(peer)).is_none() {
            Arc::make_mut(&mut self.order).push(ip);
        }
    }
    fn local_metrics(&mut self, ip: u8, report: Metrics) -> bool {
        let peer = self.by_ip(ip).unwrap();
        if (peer.ms, peer.loss_tenths) == (Some(report.ms), report.loss_tenths) {
            return false;
        }
        report.apply(self.edit(ip));
        true
    }
}
impl FromIterator<Peer> for Members {
    fn from_iter<I: IntoIterator<Item = Peer>>(peers: I) -> Self {
        let mut members = Self::default();
        for peer in peers {
            members.insert(peer);
        }
        members
    }
}
impl std::ops::Index<usize> for Members {
    type Output = Peer;
    fn index(&self, index: usize) -> &Peer {
        self.get(index).unwrap()
    }
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub subnet: Subnet,
    pub ip: u8,
    pub peers: Members,
    pub sent: u64,
    pub received: u64,
    pub up: u64,
    pub down: u64,
    pub admin: bool,
    management: Option<async_channel::Sender<Request>>,
    pub reconnecting: bool,
}
impl Snapshot {
    pub fn can_manage(&self) -> bool {
        self.admin && !self.reconnecting
    }

    fn update_sample(
        &mut self,
        report: Metrics,
        previous: &mut (u64, u64),
        elapsed: Duration,
        silence: Duration,
    ) -> bool {
        let totals = (self.sent, self.received);
        let seconds = elapsed.as_secs_f64();
        let up = ((self.sent - previous.0) as f64 / seconds) as u64;
        let down = ((self.received - previous.1) as f64 / seconds) as u64;
        let reconnecting = silence >= Duration::from_secs(5);
        let metrics_changed = self.peers.local_metrics(self.ip, report);
        let changed = metrics_changed
            || *previous != totals
            || (self.up, self.down, self.reconnecting) != (up, down, reconnecting);
        *previous = totals;
        (self.up, self.down, self.reconnecting) = (up, down, reconnecting);
        changed
    }

    pub async fn moderate(&self, cmd: Command) -> Result<(), String> {
        let offline = || "管理连接已断开".to_string();
        let queue = self.management.as_ref().ok_or_else(offline)?;
        let (reply, result) = tokio::sync::oneshot::channel();
        queue
            .try_send(Request { cmd, reply })
            .map_err(|_| "管理请求繁忙或已断开".to_string())?;
        timeout(Duration::from_secs(7), result)
            .await
            .map_err(|_| "管理请求超时，请刷新成员列表".to_string())?
            .map_err(|_| offline())?
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    net: Id,
    device: Id,
    registered: bool,
}
struct Link {
    subnet: Subnet,
    _ep: Endpoint,
    conn: Connection,
    tx: SendStream,
    rx: RecvStream,
    grant: Grant,
}
impl Drop for Link {
    fn drop(&mut self) {
        self.conn.close(0u32.into(), b"leave");
    }
}
impl Link {
    async fn connect(opts: &Options) -> Result<Self> {
        let server = &opts.server;
        // Resolve again on each attempt so a DNS change can restore the connection.
        let dest = tokio::net::lookup_host((server.host.as_str(), server.port))
            .await?
            .find_map(|a| {
                if let SocketAddr::V4(v) = a {
                    Some(v)
                } else {
                    None
                }
            })
            .context("无法解析 IPv4 地址")?;
        let (ep, conn) = transport::dial(dest, &server.dir).await?;
        let (mut tx, mut rx) = conn.open_bi().await?;
        send(&mut tx, HELLO, 1, &()).await?;
        let offer: Offer = recv(&mut rx).await?.parse(OFFER, 1)?;
        ensure!(offer.mtu == MTU as u16, "虚拟网卡 MTU 不匹配");
        ensure!(
            !offer.subnet.contains(*dest.ip()),
            "服务器地址不能位于虚拟网段 {}",
            offer.subnet
        );
        let folder = server.dir.join(hex(&offer.net));
        let profile = folder.join("profile.json");
        let key = folder.join("device.key");
        let (mut id, token) = if let Some(id) = json::<Identity>(&profile)? {
            ensure!(id.net == offer.net, "网络标识不匹配");
            let token: [u8; 32] = std::fs::read(&key)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("设备凭据损坏"))?;
            (id, token)
        } else {
            let token = rand::random::<[u8; 32]>();
            let id = Identity {
                net: offer.net,
                device: rand::random(),
                registered: false,
            };
            save(&key, &token)?;
            write_json(&profile, &id)?;
            (id, token)
        };
        let auth = Auth {
            net: id.net,
            device: id.device,
            token,
            name: opts.name.as_str(),
            password: opts.password.as_str(),
            admin: opts.admin.as_str(),
        };
        send(&mut tx, if id.registered { LOGIN } else { JOIN }, 2, &auth).await?;
        let f = recv(&mut rx).await?;
        if f.kind == ERROR {
            let msg: String = f.parse(ERROR, 2)?;
            bail!(Rejected(
                msg.chars().filter(|c| !c.is_control()).take(80).collect()
            ))
        }
        let grant: Grant = f.parse(ACCEPT, 2)?;
        ensure!(
            auth.admin.is_empty() || grant.admin,
            Rejected("服务器未确认管理员权限".into())
        );
        ensure!(
            (1..=offer.subnet.capacity()).contains(&grant.ip),
            "服务器分配了无效地址"
        );
        if !id.registered {
            id.registered = true;
            write_json(&profile, &id)?;
        }
        transport::check_mtu(&conn).await?;
        Ok(Self {
            subnet: offer.subnet,
            _ep: ep,
            conn,
            tx,
            rx,
            grant,
        })
    }
}
fn valid_peer(peer: &Peer, capacity: u8, admin: bool) -> bool {
    (1..=capacity).contains(&peer.ip)
        && valid_name(&peer.name)
        && peer.loss_tenths.unwrap_or(0) <= 1000
        && peer.details.is_some() == admin
}

fn initialize(stats: &mut Snapshot, peers: Vec<Peer>, grant: &Grant) -> Result<()> {
    let capacity = stats.subnet.capacity();
    ensure!(peers.len() <= capacity as usize, "服务器成员列表过长");
    let mut members = Members::default();
    for peer in peers {
        ensure!(
            valid_peer(&peer, capacity, grant.admin) && members.by_ip(peer.ip).is_none(),
            "服务器成员列表无效"
        );
        members.insert(peer);
    }
    ensure!(members.by_ip(grant.ip).is_some(), "成员列表中缺少本机");
    stats.ip = grant.ip;
    stats.admin = grant.admin;
    stats.peers = members;
    Ok(())
}

fn apply_delta(stats: &mut Snapshot, changes: Vec<MemberChange>) -> Result<bool> {
    use MemberChange::*;
    let capacity = stats.subnet.capacity();
    ensure!(
        !changes.is_empty() && changes.len() <= usize::from(capacity) * 3,
        "成员变更数量无效"
    );
    // Validate the whole batch before changing the displayed state. A replaced
    // session leaves first and is appended in join order, even with the same IP.
    let mut removed = [false; 256];
    let mut joined = [false; 256];
    let mut has_leaves = false;
    for change in &changes {
        let ip = match change {
            Joined(p) => p.ip,
            Left(ip) | Latency(ip, _) | Loss(ip, _) | Source(ip, _) => *ip,
        };
        let k = ip as usize;
        let exists = stats.peers.by_ip(ip).is_some() && !removed[k];
        ensure!(!joined[k], "同一地址收到重复变更");
        match change {
            Left(_) => {
                ensure!(exists && ip != stats.ip, "无效的离线通知");
                removed[k] = true;
                has_leaves = true;
            }
            Joined(peer) => {
                ensure!(
                    !exists && valid_peer(peer, capacity, stats.admin),
                    "无效的加入通知"
                );
                joined[k] = true;
            }
            Latency(..) => ensure!(exists, "延迟变更对象无效"),
            Loss(_, n) => ensure!(exists && n.unwrap_or(0) <= 1000, "丢包率变更无效"),
            Source(..) => ensure!(exists && stats.admin, "真实地址变更无效"),
        }
    }
    if has_leaves {
        Arc::make_mut(&mut stats.peers.order).retain(|&ip| !removed[ip as usize]);
    }
    let mut changed = false;
    for change in changes {
        match change {
            Left(ip) => *stats.peers.slot(ip) = None,
            Joined(peer) => stats.peers.insert(peer),
            // Local measurements are newer than the relay's last sample.
            Latency(ip, n) if ip != stats.ip => stats.peers.edit(ip).ms = Some(n),
            Loss(ip, n) if ip != stats.ip => stats.peers.edit(ip).loss_tenths = n,
            Latency(..) | Loss(..) => continue,
            Source(ip, addr) => {
                stats
                    .peers
                    .edit(ip)
                    .details
                    .as_mut()
                    .context("缺少管理员详情")?
                    .source = addr;
            }
        }
        changed = true;
    }
    Ok(changed)
}
const LOSS_WINDOW: Duration = Duration::from_secs(30);

#[derive(Default)]
struct LossWindow {
    samples: VecDeque<(Instant, u64, u64)>,
}

impl LossWindow {
    fn report(&mut self, now: Instant, path: &quinn::PathStats) -> Metrics {
        Metrics {
            ms: path.rtt.as_millis() as u32,
            loss_tenths: self.sample(now, path),
        }
    }

    fn sample(&mut self, now: Instant, path: &quinn::PathStats) -> Option<u16> {
        // Quinn excludes lost MTU probes from lost_packets, but counts sent probes.
        let sent = path.sent_packets.saturating_sub(path.sent_plpmtud_probes);
        let lost = path.lost_packets;
        self.samples.push_back((now, sent, lost));
        while self
            .samples
            .front()
            .is_some_and(|(t, _, _)| now.duration_since(*t) > LOSS_WINDOW)
        {
            self.samples.pop_front();
        }
        let &(_, start_sent, start_lost) = self.samples.front()?;
        let sent = sent.saturating_sub(start_sent);
        if sent == 0 {
            return None;
        }
        let lost = lost.saturating_sub(start_lost).min(sent);
        Some((1000.0 * lost as f64 / sent as f64).round() as u16)
    }
}

async fn online(
    link: &mut Link,
    port: &Port,
    stats: &mut Snapshot,
    ui: &async_channel::Sender<Snapshot>,
    commands: async_channel::Receiver<Request>,
) -> Result<()> {
    let c = &link.conn;
    let mut command_id = 3u64;
    let mut pending_reply = None;
    let mut report_seq = 1u64;
    let initial = c.stats();
    let mut last_acks = initial.frame_rx.acks;
    let mut last_ack = Instant::now();
    let mut sample = last_ack;
    let mut loss = LossWindow::default();
    let local = loss.report(sample, &initial.path);
    stats.peers.local_metrics(stats.ip, local);
    let _ = ui.force_send(stats.clone());
    c.send_datagram(local.encode(report_seq))?;
    let mut previous = (stats.sent, stats.received);
    let mut tick = interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    tick.tick().await;
    loop {
        // Keep this read pinned across unrelated events until the entire frame arrives.
        let mut read = std::pin::pin!(recv(&mut link.rx));
        let frame = loop {
            tokio::select! {
                result = &mut read => break result?,
                Ok(request) = commands.recv(), if pending_reply.is_none() => {
                    command_id += 1;
                    timeout(Duration::from_secs(3), send(&mut link.tx, MODERATE, command_id, &request.cmd)).await??;
                    pending_reply = Some(request.reply);
                }
                r = c.read_datagram() => {
                    let b = r?;
                    if let Some(Datagram::Data(payload)) = unpack(&b)
                        && port.accepts_inbound(payload)
                    {
                        stats.received += payload.len() as u64;
                        (port.inject)(b.slice(DATAGRAM_HEADER..))?;
                    }
                }
                outgoing = port.rx.recv() => {
                    let (_, p) = outgoing.context("虚拟网卡已停止")?;
                    if port.accepts_outbound(&p) {
                        c.send_datagram(data_packet(&p))?;
                        stats.sent += p.len() as u64;
                    }
                }
                _ = tick.tick() => {
                    ensure!(c.max_datagram_size().unwrap_or(0) >= WIRE, "路径 MTU 不足");
                    let now = Instant::now();
                    let quic = c.stats();
                    if quic.frame_rx.acks != last_acks {
                        last_acks = quic.frame_rx.acks;
                        last_ack = now;
                    }
                    let silence = now.duration_since(last_ack);
                    ensure!(silence < DISCONNECT_TIMEOUT, "QUIC 确认超时");
                    let local = loss.report(now, &quic.path);
                    report_seq += 1;
                    c.send_datagram(local.encode(report_seq))?;
                    if stats.update_sample(local, &mut previous, now.duration_since(sample), silence) {
                        let _ = ui.force_send(stats.clone());
                    }
                    sample = now;
                }
            }
        };
        if frame.kind == RESULT {
            let reply = frame.parse(RESULT, command_id)?;
            if let Some(sender) = pending_reply.take() {
                let _ = sender.send(reply);
            }
        } else if apply_delta(stats, frame.parse(MEMBER_DELTA, 0)?)? {
            // Keep the latest state even if no further samples change.
            let _ = ui.force_send(stats.clone());
        }
    }
}

pub type Factory = Arc<dyn Fn(Subnet, u8) -> Result<Port> + Send + Sync>;
pub async fn run(
    base: PathBuf,
    opts: Arc<Options>,
    ui: async_channel::Sender<Snapshot>,
    cancel: CancellationToken,
) -> Result<()> {
    let dir = base.clone();
    let session = run_with(
        opts,
        ui,
        cancel,
        Arc::new(move |subnet, ip| crate::adapter_worker::open(&base, subnet, ip)),
    );
    tokio::pin!(session);
    loop {
        let result = tokio::select! {
            result = &mut session => Some(result),
            _ = sleep(Duration::from_secs(5)) => None,
        };
        if let Some(msg) = packets::diagnostics() {
            let path = dir.clone();
            tokio::task::spawn_blocking(move || log(&path, &msg));
        }
        if let Some(result) = result {
            return result;
        }
    }
}
pub async fn run_with(
    opts: Arc<Options>,
    ui: async_channel::Sender<Snapshot>,
    cancel: CancellationToken,
    open: Factory,
) -> Result<()> {
    ensure!(valid_name(&opts.name), "请填写昵称，最多 64 字节");
    ensure!(opts.password.len() <= 256, "服务器密码最长 256 字节");
    let mut stats = Snapshot::default();
    let mut adapter: Option<Port> = None;
    let mut retry = 0u32;
    let mut since = None::<Instant>;
    loop {
        let result = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            r = timeout(Duration::from_secs(17), Link::connect(&opts)) =>
                r.context("连接超时").and_then(|v| v),
        };
        match result {
            Ok(mut link) => {
                let ip = link.grant.ip;
                let subnet = link.subnet;
                if adapter
                    .as_ref()
                    .is_none_or(|p| p.subnet != subnet || p.ip != ip || p.rx.is_closed())
                {
                    drop(adapter.take());
                    let create = open.clone();
                    let p = tokio::task::spawn_blocking(move || create(subnet, ip)).await??;
                    if cancel.is_cancelled() {
                        return Ok(());
                    }
                    adapter = Some(p);
                }
                let p = adapter.as_ref().unwrap();
                let ready = async {
                    send(&mut link.tx, READY, 3, &link.grant.sid).await?;
                    let peers = recv(&mut link.rx).await?.parse(ONLINE, 3)?;
                    stats.subnet = subnet;
                    initialize(&mut stats, peers, &link.grant)
                };
                // The relay may still be probing its own outbound path after we send READY.
                let ready_timeout = transport::MTU_TIMEOUT + Duration::from_secs(2);
                let activation = tokio::select! {
                    _ = cancel.cancelled() => return Ok(()),
                    r = timeout(ready_timeout, ready) =>
                        r.context("等待上线超时").and_then(|x| x),
                };
                if let Err(err) = activation {
                    if stats.peers.is_empty() {
                        return Err(err);
                    }
                } else {
                    stats.reconnecting = false;
                    let (submit, commands) = async_channel::bounded(1);
                    stats.management = Some(submit);
                    retry = 0;
                    since = None;
                    let r = tokio::select! {
                        _ = cancel.cancelled() => return Ok(()),
                        r = online(&mut link, p, &mut stats, &ui,commands) => r,
                    };
                    if let Some(quinn::ConnectionError::ApplicationClosed(e)) =
                        link.conn.close_reason()
                    {
                        match e.error_code.into_inner() {
                            n if n == REPLACED as u64 => bail!("设备已在其他位置登录"),
                            n if n == KICKED as u64 => bail!("管理员已将你踢出服务器"),
                            n if n == BANNED as u64 => bail!("此设备已被管理员封禁"),
                            _ => {}
                        }
                    }
                    if p.rx.is_closed() {
                        return r;
                    }
                }
            }
            Err(e)
                if stats.peers.is_empty()
                    || e.is::<transport::HandshakeRefusal>()
                    || e.is::<Rejected>() =>
            {
                return Err(e);
            }
            Err(_) => {}
        }
        // A loss of ACKs can set reconnecting before the connection ends.
        // Only the first failed attempt starts a new retry interval.
        if since.is_none() {
            stats.management = None;
            stats.reconnecting = true;
            stats.up = 0;
            stats.down = 0;
            for &ip in stats.peers.order.clone().iter() {
                if stats
                    .peers
                    .by_ip(ip)
                    .is_some_and(|p| p.ms.is_some() || p.loss_tenths.is_some())
                {
                    let p = stats.peers.edit(ip);
                    p.ms = None;
                    p.loss_tenths = None;
                }
            }
            // No periodic refresh while offline. Supersede an older queued snapshot.
            let _ = ui.force_send(stats.clone());
        }
        let expired = since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(120);
        if expired {
            drop(adapter.take());
        }
        let delay = if expired {
            30000
        } else {
            (500u64 << retry.min(4)).min(5000) + rand::random_range(0..200)
        };
        retry = retry.saturating_add(1);
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            _ = sleep(Duration::from_millis(delay)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members_for_test(admin: bool) -> Snapshot {
        let mut stats = Snapshot::default();
        let peers = (1..=3)
            .map(|ip| Peer {
                name: format!("guest{ip}"),
                ip,
                ms: Some(30),
                loss_tenths: Some(0),
                details: admin.then_some(Details {
                    source: [127, 0, 0, 1].into(),
                    session: [ip; 16],
                }),
            })
            .collect();
        initialize(
            &mut stats,
            peers,
            &Grant {
                ip: 2,
                admin,
                sid: [2; 16],
            },
        )
        .unwrap();
        stats
    }

    #[test]
    fn management_requires_a_connected_admin() {
        assert!(!members_for_test(false).can_manage());
        let mut admin = members_for_test(true);
        assert!(admin.can_manage());
        admin.reconnecting = true;
        assert!(!admin.can_manage());
    }

    #[test]
    fn idle_samples_only_notify_on_visible_changes() {
        let mut stats = members_for_test(false);
        let mut previous = (0, 0);
        let mut sample = |s: &mut Snapshot, ms, loss_tenths, silence| {
            s.update_sample(
                Metrics { ms, loss_tenths },
                &mut previous,
                Duration::from_secs(1),
                Duration::from_secs(silence),
            )
        };
        assert!(!sample(&mut stats, 30, Some(0), 0));
        assert!(sample(&mut stats, 31, Some(0), 0));
        assert!(sample(&mut stats, 31, Some(1), 0));
        assert!(!sample(&mut stats, 31, Some(1), 4));
        assert!(sample(&mut stats, 31, Some(1), 5));
        assert!(stats.reconnecting);
        assert!(!sample(&mut stats, 31, Some(1), 7));
        assert!(sample(&mut stats, 31, Some(1), 0));
        assert!(!stats.reconnecting);
        for i in 1..=2 {
            stats.sent = i * 80;
            stats.received = i * 120;
            assert!(sample(&mut stats, 31, Some(1), 0));
            assert_eq!((stats.up, stats.down), (80, 120));
        }
        assert!(sample(&mut stats, 31, Some(1), 0));
        assert_eq!((stats.up, stats.down), (0, 0));
        assert!(!sample(&mut stats, 31, Some(1), 0));
    }

    #[test]
    fn delta_preserves_order_and_admin_data_on_ip_reuse() -> Result<()> {
        use MemberChange::*;
        let mut stats = members_for_test(true);
        let mut new = stats.peers[0].clone();
        new.details.as_mut().unwrap().session = [90; 16];
        let addr = [192, 168, 1, 9].into();
        apply_delta(
            &mut stats,
            vec![
                Left(1),
                Source(3, addr),
                Latency(3, 44),
                Loss(3, None),
                Joined(new.clone()),
            ],
        )?;
        assert_eq!(
            stats.peers.iter().map(|p| p.ip).collect::<Vec<_>>(),
            [2, 3, 1]
        );
        assert_eq!(stats.peers[0].ip, stats.ip);
        assert_eq!(stats.peers[1].details.unwrap().source, addr);
        assert_eq!(
            (stats.peers[1].ms, stats.peers[1].loss_tenths),
            (Some(44), None)
        );
        assert_eq!(stats.peers[2], new);
        Ok(())
    }

    #[test]
    fn delta_shares_unchanged_rows_and_ignores_stale_local_metrics() -> Result<()> {
        use MemberChange::*;
        let mut stats = members_for_test(false);
        let previous = stats.clone();
        assert!(!apply_delta(
            &mut stats,
            vec![Latency(2, 80), Loss(2, Some(40))]
        )?);
        assert!(apply_delta(
            &mut stats,
            vec![Latency(3, 50), Latency(2, 80), Loss(2, Some(40))],
        )?);
        assert!(previous.peers.shares_order(&stats.peers));
        assert!(std::ptr::eq(&previous.peers[0], &stats.peers[0]));
        assert!(std::ptr::eq(&previous.peers[1], &stats.peers[1]));
        assert_eq!(previous.peers[2].ms, Some(30));
        assert_eq!(stats.peers[2].ms, Some(50));
        Ok(())
    }

    #[test]
    fn delta_rejects_invalid_changes_before_mutating() {
        use MemberChange::*;
        let mut stats = members_for_test(false);
        let original = stats.peers.clone();
        for change in [
            Left(2),
            Loss(1, Some(1001)),
            Joined(original[0].clone()),
            Latency(4, 1),
            Source(1, [127, 0, 0, 1].into()),
        ] {
            assert!(apply_delta(&mut stats, vec![Latency(3, 17), change]).is_err());
            assert_eq!(stats.peers, original);
        }
    }

    #[test]
    fn client_loss_uses_30_seconds_of_packet_deltas() {
        let mut window = LossWindow::default();
        let now = Instant::now();
        let mut path = quinn::PathStats::default();
        path.rtt = Duration::from_millis(68);
        path.sent_packets = 1200;
        path.lost_packets = 75;
        assert_eq!(
            window.report(now, &path),
            Metrics {
                ms: 68,
                loss_tenths: None
            }
        );
        path.sent_packets += 104;
        path.sent_plpmtud_probes += 4;
        path.lost_packets += 3;
        assert_eq!(window.sample(now + Duration::from_secs(1), &path), Some(30));
        path.sent_packets += 200;
        assert_eq!(
            window.sample(now + Duration::from_secs(30), &path),
            Some(10)
        );
        assert_eq!(window.sample(now + Duration::from_secs(31), &path), Some(0));
        assert_eq!(window.sample(now + Duration::from_secs(62), &path), None);
    }

    #[test]
    fn client_loss_ignores_mtu_probes_and_bounds_late_losses() {
        let mut window = LossWindow::default();
        let now = Instant::now();
        let mut path = quinn::PathStats::default();
        assert_eq!(window.sample(now, &path), None);
        path.sent_packets = 1;
        path.sent_plpmtud_probes = 1;
        assert_eq!(window.sample(now + Duration::from_secs(1), &path), None);
        path.sent_packets += 1;
        path.lost_packets = 2;
        assert_eq!(
            window.sample(now + Duration::from_secs(2), &path),
            Some(1000)
        );
    }
}

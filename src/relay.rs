use crate::{daily_log::Journal, packets, protocol::*, store::*, transport};
use anyhow::{Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use indexmap::IndexMap;
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{
    sync::{Semaphore, mpsc},
    time::{MissedTickBehavior, interval, timeout},
};

#[derive(Serialize, Deserialize)]
struct Registration {
    device: Id,
    token_hash: [u8; 32],
    enabled: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    version: u8,
    id: Id,
    members: Vec<Registration>,
}
// Track only failed server-password checks, never the password itself.
#[derive(Default)]
struct PasswordAttempts(HashMap<IpAddr, Vec<Instant>>);
impl PasswordAttempts {
    fn verify(
        &mut self,
        ip: IpAddr,
        expected: &str,
        supplied: &str,
        now: Instant,
        log: &Journal,
    ) -> Result<()> {
        const LIMIT: usize = 5;
        const WINDOW: Duration = Duration::from_secs(300);
        const LOCKOUT: Duration = Duration::from_secs(600);
        ensure!(supplied.len() <= 256, "服务器密码最长 256 字节");
        if expected.is_empty() {
            ensure!(supplied.is_empty(), "服务器密码错误，此服务器无需密码");
            return Ok(());
        }
        if let Some(times) = self.0.get(&ip)
            && times.len() == LIMIT
        {
            let remaining = LOCKOUT.saturating_sub(now.duration_since(times[LIMIT - 1]));
            ensure!(
                remaining.is_zero(),
                "服务器密码验证已临时限制，请在 {} 秒后重试",
                remaining.as_millis().div_ceil(1000)
            );
        }
        if bool::from(digest(expected.as_bytes()).ct_eq(&digest(supplied.as_bytes()))) {
            self.0.remove(&ip);
            return Ok(());
        }
        if self.0.len() >= 8192 && !self.0.contains_key(&ip) {
            self.0.retain(|_, times| {
                times
                    .last()
                    .is_some_and(|t| now.duration_since(*t) < LOCKOUT)
            });
            ensure!(self.0.len() < 8192, "验证请求过多，请稍后重试");
        }
        let times = self.0.entry(ip).or_default();
        times.retain(|t| now.duration_since(*t) < WINDOW);
        times.push(now);
        if times.len() == LIMIT {
            log.record(format!(
                "临时封禁 IP={ip} 范围=服务器密码 时长={}秒",
                LOCKOUT.as_secs()
            ));
            bail!("服务器密码错误次数过多，请在 10 分钟后重试");
        }
        bail!("服务器密码错误，还可尝试 {} 次", LIMIT - times.len())
    }
}

struct Authorization {
    admin: bool,
    new_device: bool,
}
struct Registry {
    path: PathBuf,
    net: Network,
    attempts: PasswordAttempts,
}
impl Registry {
    fn load(root: &Path) -> Result<Self> {
        let path = root.join("networks/default.json");
        let net: Network = if let Some(n) = json(&path)? {
            n
        } else {
            let n = Network {
                version: 1,
                id: rand::random(),
                members: vec![],
            };
            write_json(&path, &n)?;
            n
        };
        let mut ids = HashSet::new();
        ensure!(
            net.version == 1 && net.members.iter().all(|m| ids.insert(m.device)),
            "成员文件无效"
        );
        Ok(Self {
            path,
            net,
            attempts: PasswordAttempts::default(),
        })
    }
    fn authorize(&self, cfg: &Settings, a: &Auth, first: bool) -> Result<Authorization> {
        ensure!(
            a.net == self.net.id && valid_name(&a.name) && a.admin.len() <= 256,
            "入网请求无效"
        );
        let admin = !a.admin.is_empty();
        if admin {
            ensure!(
                !cfg.admin_key.is_empty()
                    && bool::from(
                        digest(a.admin.as_bytes()).ct_eq(&digest(cfg.admin_key.as_bytes()))
                    ),
                "管理员密钥错误"
            )
        }
        if let Some(m) = self.net.members.iter().find(|m| m.device == a.device) {
            let hash = digest(a.token);
            ensure!(bool::from(m.token_hash.ct_eq(&hash)), "设备未获授权");
            ensure!(m.enabled, "此设备已被封禁");
            return Ok(Authorization {
                admin,
                new_device: false,
            });
        }
        ensure!(first, "设备登记已移除");
        Ok(Authorization {
            admin,
            new_device: true,
        })
    }
    fn register(&mut self, a: &Auth) -> Result<()> {
        self.net.members.push(Registration {
            device: a.device,
            token_hash: digest(a.token),
            enabled: true,
        });
        // The registry lock covers the write. Undo just this change on failure.
        if write_json(&self.path, &self.net).is_err() {
            self.net.members.pop();
            bail!("服务器无法保存登记信息");
        }
        Ok(())
    }
    fn ban(&mut self, device: Id) -> Result<()> {
        let index = self
            .net
            .members
            .iter()
            .position(|m| m.device == device)
            .ok_or_else(|| anyhow::anyhow!("设备不存在"))?;
        let previous = std::mem::replace(&mut self.net.members[index].enabled, false);
        if write_json(&self.path, &self.net).is_err() {
            self.net.members[index].enabled = previous;
            bail!("无法保存封禁记录");
        }
        Ok(())
    }
}
struct Bucket {
    tokens: f64,
    last: Instant,
    rate: f64,
    cap: f64,
}
impl Bucket {
    fn new(rate: f64, cap: f64) -> Self {
        Self {
            tokens: cap,
            last: Instant::now(),
            rate,
            cap,
        }
    }
    fn take(&mut self) -> bool {
        let now = Instant::now();
        self.tokens =
            (self.tokens + self.rate * now.duration_since(self.last).as_secs_f64()).min(self.cap);
        self.last = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}
// A group shares the same last queued state. Record only the first value
// before each edit, so repeated reports coalesce and reversals cancel out.
#[derive(Clone, Copy)]
struct Before {
    details: Details,
    ms: Option<u32>,
    loss: Option<u16>,
}
impl Before {
    fn capture(peer: &Peer, details: Details) -> Self {
        Self {
            details,
            ms: peer.ms,
            loss: peer.loss_tenths,
        }
    }
}
struct Recipient {
    ip: u8,
    admin: bool,
    tx: mpsc::Sender<Bytes>,
}
// Shared by all groups on the publisher task. Queued frames own their bytes.
#[derive(Default)]
struct DeltaBuffer {
    delta: Vec<MemberChange>,
    joins: Vec<MemberChange>,
    encoded: BytesMut,
}
#[derive(Default)]
struct Group {
    recipients: Vec<Recipient>,
    dirty: IndexMap<u8, Option<Before>>,
}
impl Group {
    fn joined(&mut self, ip: u8) {
        // A reused address must follow every earlier join, even if it was
        // already touched by a metric change in this batch.
        let before = self.dirty.shift_remove(&ip).flatten();
        self.dirty.insert(ip, before);
    }

    fn changes<'a>(
        &self,
        scratch: &mut DeltaBuffer,
        lookup: impl Fn(u8) -> Option<(&'a Peer, Details)>,
    ) -> bool {
        use MemberChange::*;
        let admin = self.recipients.iter().any(|r| r.admin);
        let DeltaBuffer { delta, joins, .. } = scratch;
        delta.clear();
        let mut has_private = false;
        for (&ip, &before) in &self.dirty {
            let current = lookup(ip);
            if let (Some(old), Some((peer, details))) = (before, current)
                && old.details.session == details.session
            {
                if let Some(ms) = peer.ms
                    && old.ms != peer.ms
                {
                    delta.push(Latency(ip, ms));
                }
                if old.loss != peer.loss_tenths {
                    delta.push(Loss(ip, peer.loss_tenths));
                }
                if admin && old.details.source != details.source {
                    has_private = true;
                    delta.push(Source(ip, details.source));
                }
                continue;
            }
            if before.is_some() {
                delta.push(Left(ip));
            }
            if let Some((peer, details)) = current {
                joins.push(Joined(Peer {
                    details: admin.then_some(details),
                    ..peer.clone()
                }));
            }
        }
        has_private |= admin && !joins.is_empty();
        delta.append(joins);
        has_private
    }

    // Most ticks have a single group with no backpressure. Keep its backing
    // storage and separate only writers that still need the previous state.
    fn deliver(&mut self, ready: &mut Group, mut accepted: impl FnMut(&Recipient) -> bool) {
        if ready.recipients.is_empty() {
            std::mem::swap(&mut ready.recipients, &mut self.recipients);
            self.recipients
                .extend(ready.recipients.extract_if(.., |r| !accepted(r)));
        } else {
            ready
                .recipients
                .extend(self.recipients.extract_if(.., |r| accepted(r)));
        }
        if self.recipients.is_empty() && self.dirty.capacity() > ready.dirty.capacity() {
            self.dirty.clear();
            std::mem::swap(&mut self.dirty, &mut ready.dirty);
        }
    }

    fn flush<'a>(
        &mut self,
        ready: &mut Group,
        scratch: &mut DeltaBuffer,
        lookup: impl Fn(u8) -> Option<(&'a Peer, Details)>,
    ) -> Result<()> {
        use MemberChange::*;
        let has_private = self.changes(scratch, lookup);
        let DeltaBuffer { delta, encoded, .. } = scratch;
        if delta.is_empty() {
            self.deliver(ready, |_| true);
            return Ok(());
        }
        // Mixed groups share the same encoded frame for metrics and leaves.
        // Derive a public frame only when the batch includes private fields.
        let frame = encode_frame_with_buffer(MEMBER_DELTA, 0, delta, encoded)?;
        let public = if has_private && self.recipients.iter().any(|r| !r.admin) {
            delta.retain_mut(|change| match change {
                Source(..) => false,
                Joined(peer) => {
                    peer.details = None;
                    true
                }
                Left(_) | Latency(..) | Loss(..) => true,
            });
            if delta.is_empty() {
                None
            } else {
                Some(encode_frame_with_buffer(MEMBER_DELTA, 0, delta, encoded)?)
            }
        } else {
            Some(frame.clone())
        };
        delta.clear();
        // A blocked writer keeps its baseline. A source-only update requires
        // no public frame, so ordinary clients can advance immediately.
        self.deliver(ready, |r| {
            let next = if r.admin {
                Some(&frame)
            } else {
                public.as_ref()
            };
            next.is_none_or(|bytes| r.tx.try_send(bytes.clone()).is_ok())
        });
        Ok(())
    }
}

struct Live {
    log_id: u64,
    device: Id,
    admin: bool,
    details: Details,
    peer: Peer,
    tx: packets::Sender,
    conn: Connection,
}
impl Live {
    fn before(&self) -> Before {
        Before::capture(&self.peer, self.details)
    }
}
#[derive(Default)]
struct Routes {
    // Log numbers follow successful joins, independent of reusable addresses.
    last_login: u64,
    // Iteration order is the order in which clients finished joining.
    live: IndexMap<u8, Live>,
    // ACCEPT assigns the address before the virtual adapter is ready.
    // Hold it only for the lifetime of that handshake.
    pending: HashMap<u8, (Id, Id)>,
    // New subscribers and backlogged writers have a distinct baseline.
    // As soon as they catch up they share the next batch with everyone else.
    groups: Vec<Group>,
}
impl Routes {
    fn list(&self, admin: bool) -> Vec<Peer> {
        self.live
            .values()
            .map(|v| Peer {
                details: admin.then_some(v.details),
                ..v.peer.clone()
            })
            .collect()
    }
    fn remove(&mut self, ip: u8) -> Option<Live> {
        let member = self.live.shift_remove(&ip)?;
        self.groups.retain_mut(|group| {
            group.recipients.retain(|r| r.ip != ip);
            group.dirty.entry(ip).or_insert(Some(member.before()));
            !group.recipients.is_empty()
        });
        Some(member)
    }
    fn insert(&mut self, member: Live, updates: mpsc::Sender<Bytes>) {
        let ip = member.peer.ip;
        for group in &mut self.groups {
            group.joined(ip);
        }
        let admin = member.admin;
        self.live.insert(ip, member);
        self.groups.push(Group {
            recipients: vec![Recipient {
                ip,
                admin,
                tx: updates,
            }],
            ..Group::default()
        });
    }

    fn publish(&mut self, scratch: &mut DeltaBuffer) -> Result<()> {
        if !self.groups.iter().any(|g| !g.dirty.is_empty()) {
            return Ok(());
        }
        let mut ready = Group::default();
        let live = &self.live;
        let result = self.groups.iter_mut().try_for_each(|group| {
            group.flush(&mut ready, scratch, |ip| {
                live.get(&ip).map(|v| (&v.peer, v.details))
            })
        });
        self.groups.retain(|g| !g.recipients.is_empty());
        if !ready.recipients.is_empty() {
            self.groups.push(ready);
        }
        result
    }

    fn reserve(&mut self, device: Id, sid: Id, limit: u8) -> Result<u8> {
        ensure!(
            !self.pending.values().any(|(id, _)| *id == device),
            "此设备正在连接"
        );
        // A replacement can take over its own slot, but a lower free IP wins.
        let ip = (1..=limit)
            .find(|ip| {
                !self.pending.contains_key(ip)
                    && self.live.get(ip).is_none_or(|v| v.device == device)
            })
            .ok_or_else(|| anyhow::anyhow!("在线人数已达上限"))?;
        self.pending.insert(ip, (device, sid));
        Ok(ip)
    }
}

struct Hub {
    log: Arc<Journal>,
    cfg: Settings,
    net: Id,
    registry: Mutex<Registry>,
    routes: Mutex<Routes>,
}
#[derive(Clone, Copy)]
struct Actor {
    ip: u8,
    sid: Id,
}
struct Lease {
    hub: Arc<Hub>,
    admin: bool,
    device: Id,
    ip: u8,
    sid: Id,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut r = self.hub.routes.lock().unwrap();
        if r.pending.get(&self.ip) == Some(&(self.device, self.sid)) {
            r.pending.remove(&self.ip);
        }
        if r.live
            .get(&self.ip)
            .is_some_and(|v| v.details.session == self.sid)
        {
            let old = r.remove(self.ip).unwrap();
            self.hub.log.record(format!("{} 已断开", old.peer.name));
        }
    }
}
impl Lease {
    fn forward(&self, data: Bytes, broadcast: &mut Bucket) {
        let Some((from, to)) = route(self.hub.cfg.subnet, &data[DATAGRAM_HEADER..]) else {
            return;
        };
        if from != self.ip || (to == 255 && !broadcast.take()) {
            return;
        }
        let now = packets::now();
        let routes = self.hub.routes.lock().unwrap();
        let live = &routes.live;
        if !live
            .get(&from)
            .is_some_and(|v| v.details.session == self.sid)
        {
            return;
        }
        if to == 255 {
            for (&dst, v) in live.iter() {
                if dst != from {
                    v.tx.push((now, data.clone()));
                }
            }
        } else if let Some(v) = live.get(&to) {
            v.tx.push((now, data));
        }
    }
    fn update(&self, change: impl FnOnce(&mut Live)) {
        let mut r = self.hub.routes.lock().unwrap();
        let Some(v) = r
            .live
            .get_mut(&self.ip)
            .filter(|v| v.details.session == self.sid)
        else {
            return;
        };
        let old = v.before();
        change(v);
        for group in &mut r.groups {
            group.dirty.entry(self.ip).or_insert(Some(old));
        }
    }
}

impl Hub {
    fn admit(self: &Arc<Self>, auth: &Auth, first: bool, source: IpAddr) -> Result<Lease> {
        let mut registry = self.registry.lock().unwrap();
        registry.attempts.verify(
            source,
            &self.cfg.password,
            &auth.password,
            Instant::now(),
            &self.log,
        )?;
        let Authorization { admin, new_device } = registry.authorize(&self.cfg, auth, first)?;
        let sid = rand::random();
        let limit = self.cfg.max_members.min(self.cfg.subnet.capacity());
        let ip = self
            .routes
            .lock()
            .unwrap()
            .reserve(auth.device, sid, limit)?;
        let lease = Lease {
            hub: self.clone(),
            admin,
            ip,
            sid,
            device: auth.device,
        };
        if new_device {
            registry.register(auth)?;
        }
        Ok(lease)
    }
    // Registration, activation and bans serialize through the registry. Never hold the
    // packet routing lock during disk I/O or let a stale dialog target a new session.
    fn activate(&self, mut live: Live, updates: mpsc::Sender<Bytes>) -> Result<(u64, Vec<Peer>)> {
        let registry = self.registry.lock().unwrap();
        let ip = live.peer.ip;
        ensure!(
            registry
                .net
                .members
                .iter()
                .any(|m| m.device == live.device && m.enabled),
            "此设备已被封禁"
        );
        let (old, id, peers) = {
            let mut routes = self.routes.lock().unwrap();
            ensure!(
                routes.pending.get(&ip) == Some(&(live.device, live.details.session)),
                "连接已取消"
            );
            routes.pending.remove(&ip);
            let previous = routes
                .live
                .iter()
                .find_map(|(&addr, v)| (v.device == live.device).then_some(addr));
            let old = previous.and_then(|addr| routes.remove(addr));
            routes.last_login += 1;
            let id = routes.last_login;
            live.log_id = id;
            let admin = live.admin;
            if let Some(old) = &old {
                self.log.record(format!(
                    "重复登录 #{} 用户={:?} 原会话已断开",
                    old.log_id, old.peer.name
                ));
            }
            self.log.record(format!(
                "登录 #{id} 用户={:?} IP={} 管理员={admin}",
                live.peer.name, live.details.source
            ));
            routes.insert(live, updates);
            (old, id, routes.list(admin))
        };
        if let Some(old) = old {
            old.conn.close(REPLACED.into(), b"replaced");
        }
        Ok((id, peers))
    }
    fn moderate(&self, actor: Actor, cmd: Command) -> Result<()> {
        let mut registry = self.registry.lock().unwrap();
        let ip = cmd.ip;
        let (device, description) = {
            let routes = self.routes.lock().unwrap();
            let user = routes
                .live
                .get(&actor.ip)
                .filter(|p| p.details.session == actor.sid && p.admin)
                .ok_or_else(|| anyhow::anyhow!("此操作需要管理员权限"))?;
            ensure!(ip != actor.ip, "不能操作自己");
            let target = routes
                .live
                .get(&ip)
                .filter(|p| p.details.session == cmd.session)
                .ok_or_else(|| anyhow::anyhow!("用户已离线或重新登录"))?;
            (
                target.device,
                format!(
                    "管理员 #{} 用户={:?} IP={} 目标=#{} 用户={:?} IP={}",
                    user.log_id,
                    user.peer.name,
                    user.conn.remote_address().ip(),
                    target.log_id,
                    target.peer.name,
                    target.conn.remote_address().ip()
                ),
            )
        };
        let (code, action) = match cmd.action {
            Action::Kick => (KICKED, "踢出"),
            Action::Ban => {
                registry.ban(device)?;
                (BANNED, "封禁")
            }
        };
        // Activations cannot replace the target while the registry is held.
        let removed = self.routes.lock().unwrap().remove(ip);
        if let Some(target) = removed {
            target.conn.close(code.into(), b"moderated");
        }
        if code == BANNED {
            self.log
                .record(format!("{action} {description} 设备={device:?}"));
        } else {
            self.log.record(format!("{action} {description}"));
        }
        Ok(())
    }
}

pub struct Server {
    endpoint: Endpoint,
    log: Arc<Journal>,
    pub fingerprint: String,
}
impl std::ops::Deref for Server {
    type Target = Endpoint;
    fn deref(&self) -> &Endpoint {
        &self.endpoint
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.endpoint.close(0u32.into(), b"shutdown");
        if let Some(msg) = packets::diagnostics() {
            self.log.record(msg);
        }
        self.log.finish();
    }
}

pub fn start(root: &Path, cfg: Settings) -> Result<Server> {
    ensure!(
        (1..=254).contains(&cfg.max_members)
            && cfg.admin_key.len() <= 256
            && cfg.password.len() <= 256,
        "服务器配置无效"
    );
    ensure!(
        !cfg.subnet.contains(*cfg.listen.ip()),
        "监听地址与虚拟网段重叠"
    );
    let reg = Registry::load(root)?;
    let (ep, fingerprint) = transport::listen(root, cfg.listen)?;
    let log = Arc::new(Journal::open(root, ep.local_addr()?)?);
    let hub = Arc::new(Hub {
        log: log.clone(),
        net: reg.net.id,
        cfg,
        registry: Mutex::new(reg),
        routes: Mutex::new(Routes::default()),
    });
    let listener = ep.clone();
    tokio::spawn(async move {
        let slots = Arc::new(Semaphore::new(usize::from(hub.cfg.max_members) + 16));
        let mut scratch = DeltaBuffer::default();
        let mut tick = interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let incoming = tokio::select! {
                _ = tick.tick() => {
                    if let Some(msg) = packets::diagnostics() { hub.log.record(msg); }
                    let result = hub.routes.lock().unwrap().publish(&mut scratch);
                    if let Err(err) = result {
                        hub.log.record(format!("成员列表更新失败：{err}"));
                    }
                    continue;
                }
                incoming = listener.accept() => match incoming {
                    Some(incoming) => incoming,
                    None => break,
                },
            };
            let Ok(permit) = slots.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            let h = hub.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(Ok(conn)) = timeout(Duration::from_secs(8), incoming).await {
                    if let Err(e) = session(&h, &conn).await {
                        log_disconnect(&h.log, &conn, None, &e);
                    }
                    conn.close(0u32.into(), b"end");
                }
            });
        }
    });
    Ok(Server {
        endpoint: ep,
        log,
        fingerprint,
    })
}
fn log_disconnect(log: &Journal, conn: &Connection, id: Option<u64>, error: &anyhow::Error) {
    if matches!(
        conn.close_reason(),
        Some(quinn::ConnectionError::LocallyClosed | quinn::ConnectionError::ApplicationClosed(_))
    ) {
        return;
    }
    let number = id.map(|n| format!(" #{n}")).unwrap_or_default();
    log.record(format!(
        "异常断开{number} IP={} 原因={error}",
        conn.remote_address().ip()
    ));
}

async fn handshake(
    hub: &Arc<Hub>,
    conn: &Connection,
) -> Result<(SendStream, RecvStream, Lease, String)> {
    let (mut tx, mut rx) = conn.accept_bi().await?;
    let _: () = recv(&mut rx).await?.parse(HELLO, 1)?;
    send(
        &mut tx,
        OFFER,
        1,
        &Offer {
            net: hub.net,
            subnet: hub.cfg.subnet,
            mtu: MTU as u16,
        },
    )
    .await?;
    let frame = recv(&mut rx).await?;
    ensure!(matches!(frame.kind, JOIN | LOGIN), "登录类型错误");
    ensure!(frame.id == 2, "控制消息顺序错误");
    let a: Auth = frame.decode_body()?;
    let h = hub.clone();
    let source = conn.remote_address().ip();
    let (result, name) =
        tokio::task::spawn_blocking(move || (h.admit(&a, frame.kind == JOIN, source), a.name))
            .await?;
    let lease = match result {
        Ok(x) => x,
        Err(e) => {
            send(&mut tx, ERROR, 2, &e.to_string()).await?;
            tx.finish()?;
            let _ = tx.stopped().await;
            conn.close(0u32.into(), b"rejected");
            bail!("拒绝登录")
        }
    };
    let grant = Grant {
        sid: lease.sid,
        ip: lease.ip,
        admin: lease.admin,
    };
    send(&mut tx, ACCEPT, 2, &grant).await?;
    transport::check_mtu(conn).await?;
    let sid: Id = recv(&mut rx).await?.parse(READY, 3)?;
    ensure!(grant.sid == sid, "会话不匹配");
    Ok((tx, rx, lease, name))
}

async fn session(hub: &Arc<Hub>, conn: &Connection) -> Result<()> {
    let (mut tx, mut rx, lease, name) =
        timeout(Duration::from_secs(30), handshake(hub, conn)).await??;
    let (out, queue) = packets::channel();
    let (updates, mut members) = mpsc::channel(1);
    let IpAddr::V4(source) = conn.remote_address().ip() else {
        bail!("仅支持 IPv4");
    };
    let peer = Peer {
        name,
        ip: lease.ip,
        ms: None,
        loss_tenths: None,
        details: None,
    };
    let live = Live {
        log_id: 0,
        device: lease.device,
        admin: lease.admin,
        details: Details {
            source,
            session: lease.sid,
        },
        peer,
        tx: out,
        conn: conn.clone(),
    };
    let h = lease.hub.clone();
    let (log_id, initial) =
        tokio::task::spawn_blocking(move || h.activate(live, updates)).await??;
    let mut publish = async |mut tx: SendStream| {
        loop {
            // A member update must not discard a partially read command.
            let mut read = std::pin::pin!(recv(&mut rx));
            let frame = loop {
                tokio::select! {
                    Some(update) = members.recv() => {
                        timeout(Duration::from_secs(5), tx.write_chunk(update)).await??;
                    }
                    result = &mut read => break result?,
                }
            };
            ensure!(frame.kind == MODERATE, "控制消息顺序错误");
            let cmd: Command = frame.decode_body()?;
            let id = frame.id;
            let actor = Actor {
                ip: lease.ip,
                sid: lease.sid,
            };
            let h = lease.hub.clone();
            let result = tokio::task::spawn_blocking(move || h.moderate(actor, cmd))
                .await?
                .map_err(|e| e.to_string());
            if let Err(ref reason) = result {
                lease.hub.log.record(format!(
                    "管理请求被拒绝 #{log_id} IP={} 原因={reason}",
                    conn.remote_address().ip()
                ));
            }
            timeout(Duration::from_secs(5), send(&mut tx, RESULT, id, &result)).await??;
        }
    };
    let data = async {
        let mut check = interval(Duration::from_secs(1));
        check.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut last_report = 0;
        let mut last_metrics = None;
        let mut last_source = source;
        // Protect peers from broadcast storms without throttling unicast traffic.
        let mut broadcast = Bucket::new(10., 20.);
        let mut silence = Instant::now();
        loop {
            tokio::select! {
                _ = check.tick() => {
                    ensure!(silence.elapsed() < DISCONNECT_TIMEOUT, "无回应");
                    if let IpAddr::V4(ip) = conn.remote_address().ip() && last_source != ip {
                        last_source = ip;
                        lease.update(|v| v.details.source = ip);
                    }
                    ensure!(conn.max_datagram_size().unwrap_or_default() >= WIRE, "MTU 不足");
                }
                Ok((_, p)) = queue.recv() => { conn.send_datagram(p)?; }
                buf = conn.read_datagram() => {
                    let buf = buf?;
                    match unpack(&buf) {
                        Some(Datagram::Data(_)) => {
                            silence = Instant::now();
                            lease.forward(buf, &mut broadcast);
                        }
                        Some(Datagram::Report { seq, metrics }) if seq > last_report => {
                            // Every fresh report keeps the session alive. Only changes need the routing lock.
                            last_report = seq;
                            silence = Instant::now();
                            if last_metrics != Some(metrics) {
                                last_metrics = Some(metrics);
                                lease.update(|v| metrics.apply(&mut v.peer));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    };
    let result: Result<()> = async {
        send(&mut tx, ONLINE, 3, &initial).await?;
        drop(initial);
        tokio::select! {
            r = publish(tx) => r,
            r = data => r,
        }
    }
    .await;
    if let Err(e) = result {
        log_disconnect(&hub.log, conn, Some(log_id), &e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn roster(count: u8) -> IndexMap<u8, (Peer, Details)> {
        (1..=count)
            .map(|ip| {
                (
                    ip,
                    (
                        Peer {
                            ip,
                            name: format!("guest{ip}"),
                            ms: Some(30),
                            loss_tenths: Some(0),
                            details: None,
                        },
                        Details {
                            source: [127, 0, 0, ip].into(),
                            session: [ip; 16],
                        },
                    ),
                )
            })
            .collect()
    }
    fn mark(group: &mut Group, roster: &IndexMap<u8, (Peer, Details)>, ip: u8) {
        let (peer, details) = &roster[&ip];
        group
            .dirty
            .insert(ip, Some(Before::capture(peer, *details)));
    }
    fn decode_delta(frame: &Bytes) -> Result<Vec<MemberChange>> {
        assert_eq!(frame[5], MEMBER_DELTA);
        Ok(postcard::from_bytes(&frame[16..])?)
    }
    #[test]
    fn delta_only_sends_changed_fields() -> Result<()> {
        let mut scratch = DeltaBuffer::default();
        let mut now = roster(128);
        let mut batch = Group::default();
        let mut ready = Group::default();
        let (tx, mut rx) = mpsc::channel(1);
        let (admin, mut admin_rx) = mpsc::channel(1);
        batch.recipients.push(Recipient {
            ip: 1,
            admin: false,
            tx,
        });
        batch.recipients.push(Recipient {
            ip: 2,
            admin: true,
            tx: admin,
        });
        assert!(!batch.changes(&mut scratch, |_| panic!("idle tick performed a lookup")));
        assert!(scratch.delta.is_empty());
        mark(&mut batch, &now, 42);
        assert!(!batch.changes(&mut scratch, |ip| Some((&now[&ip].0, now[&ip].1))));
        assert!(scratch.delta.is_empty());
        now[&42].0.ms = Some(35);
        assert!(!batch.changes(&mut scratch, |ip| Some((&now[&ip].0, now[&ip].1))));
        assert_eq!(scratch.delta, vec![MemberChange::Latency(42, 35)]);
        batch.flush(&mut ready, &mut scratch, |ip| {
            assert_eq!(ip, 42);
            Some((&now[&ip].0, now[&ip].1))
        })?;
        let frame = rx.try_recv()?;
        assert_eq!(
            frame.as_ptr(),
            admin_rx.try_recv()?.as_ptr(),
            "metrics must share one allocation"
        );
        let full = encode_frame(ONLINE, 3, &now.values().map(|(p, _)| p).collect::<Vec<_>>())?;
        assert_eq!(decode_delta(&frame)?, vec![MemberChange::Latency(42, 35)]);
        println!(
            "128 peers, single RTT change: full={} delta={} bytes",
            full.len(),
            frame.len()
        );
        assert!(frame.len() < 32);
        mark(&mut ready, &now, 42);
        now[&42].0.loss_tenths = None;
        now[&42].1.source = [1, 2, 3, 4].into();
        let mut synced = Group::default();
        ready.flush(&mut synced, &mut scratch, |ip| {
            Some((&now[&ip].0, now[&ip].1))
        })?;
        assert_eq!(
            decode_delta(&rx.try_recv()?)?,
            vec![MemberChange::Loss(42, None)]
        );
        assert_eq!(
            decode_delta(&admin_rx.try_recv()?)?,
            vec![
                MemberChange::Loss(42, None),
                MemberChange::Source(42, [1, 2, 3, 4].into())
            ]
        );
        mark(&mut synced, &now, 42);
        now[&42].1.source = [4, 3, 2, 1].into();
        let mut ready = Group::default();
        synced.flush(&mut ready, &mut scratch, |ip| {
            Some((&now[&ip].0, now[&ip].1))
        })?;
        assert!(rx.try_recv().is_err());
        assert_eq!(
            decode_delta(&admin_rx.try_recv()?)?,
            vec![MemberChange::Source(42, [4, 3, 2, 1].into())]
        );
        assert_eq!(ready.recipients.len(), 2);
        Ok(())
    }

    #[test]
    fn stable_group_reuses_storage_across_ticks() -> Result<()> {
        let mut scratch = DeltaBuffer::default();
        let mut now = roster(128);
        let mut group = Group::default();
        let mut readers = Vec::new();
        for ip in 1..=128 {
            let (tx, rx) = mpsc::channel(1);
            group.recipients.push(Recipient {
                ip,
                admin: ip == 1,
                tx,
            });
            readers.push(rx);
        }
        let storage = group.recipients.as_ptr();
        let mut buffers = None;
        for ms in [31, 32, 32, 33] {
            mark(&mut group, &now, 42);
            let capacity = group.dirty.capacity();
            let changed = now[&42].0.ms != Some(ms);
            now[&42].0.ms = Some(ms);
            let mut ready = Group::default();
            group.flush(&mut ready, &mut scratch, |ip| {
                Some((&now[&ip].0, now[&ip].1))
            })?;
            let pointers = (scratch.delta.as_ptr(), scratch.encoded.as_ptr());
            assert_eq!(*buffers.get_or_insert(pointers), pointers);
            assert!(scratch.delta.is_empty() && scratch.joins.is_empty());
            assert!(group.recipients.is_empty());
            assert_eq!(ready.recipients.len(), 128);
            assert_eq!(ready.recipients.as_ptr(), storage);
            assert!(ready.dirty.is_empty() && ready.dirty.capacity() >= capacity);
            for rx in &mut readers {
                assert_eq!(rx.try_recv().is_ok(), changed);
            }
            group = ready;
        }
        Ok(())
    }

    #[test]
    fn mixed_roles_do_not_share_private_join_data_during_backpressure() -> Result<()> {
        let mut scratch = DeltaBuffer::default();
        let now = roster(4);
        let (tx, mut regular) = mpsc::channel(1);
        let (admin, mut privileged) = mpsc::channel(1);
        tx.try_send(Bytes::new())?;
        let mut batch = Group {
            recipients: vec![
                Recipient {
                    ip: 1,
                    admin: false,
                    tx,
                },
                Recipient {
                    ip: 2,
                    admin: true,
                    tx: admin,
                },
            ],
            ..Group::default()
        };
        batch.joined(4);
        let mut ready = Group::default();
        batch.flush(&mut ready, &mut scratch, |ip| {
            Some((&now[&ip].0, now[&ip].1))
        })?;
        let joins = scratch.joins.as_ptr();
        let mut full = now[&4].0.clone();
        full.details = Some(now[&4].1);
        assert_eq!(
            decode_delta(&privileged.try_recv()?)?,
            vec![MemberChange::Joined(full)]
        );
        assert!(regular.try_recv()?.is_empty());
        batch.flush(&mut ready, &mut scratch, |ip| {
            Some((&now[&ip].0, now[&ip].1))
        })?;
        assert_eq!(scratch.joins.as_ptr(), joins);
        assert_eq!(
            decode_delta(&regular.try_recv()?)?,
            vec![MemberChange::Joined(now[&4].0.clone())]
        );
        assert_eq!(ready.recipients.len(), 2);
        Ok(())
    }

    #[test]
    fn delta_catches_up_a_slow_writer_and_reorders_reused_addresses() -> Result<()> {
        use MemberChange::*;
        let mut scratch = DeltaBuffer::default();
        let mut now = roster(4);
        let (fast, mut a) = mpsc::channel(1);
        let (slow, mut b) = mpsc::channel(1);
        slow.try_send(Bytes::new())?;
        let mut batch = Group {
            recipients: vec![
                Recipient {
                    ip: 2,
                    admin: false,
                    tx: fast,
                },
                Recipient {
                    ip: 3,
                    admin: false,
                    tx: slow,
                },
            ],
            ..Group::default()
        };
        mark(&mut batch, &now, 1);
        batch.joined(4);
        batch.joined(1);
        now[&1].1.session = [88; 16];
        let mut ready = Group::default();
        batch.flush(&mut ready, &mut scratch, |ip| {
            Some((&now[&ip].0, now[&ip].1))
        })?;
        assert_eq!(batch.recipients.len(), 1);
        assert_eq!(
            decode_delta(&a.try_recv()?)?,
            vec![
                Left(1),
                Joined(now[&4].0.clone()),
                Joined(now[&1].0.clone())
            ]
        );
        assert!(b.try_recv()?.is_empty());
        mark(&mut batch, &now, 2);
        mark(&mut ready, &now, 2);
        now[&2].0.ms = Some(46);
        let mut caught_up = Group::default();
        for g in [&mut ready, &mut batch] {
            g.flush(&mut caught_up, &mut scratch, |ip| {
                Some((&now[&ip].0, now[&ip].1))
            })?;
        }
        assert_eq!(decode_delta(&a.try_recv()?)?, vec![Latency(2, 46)]);
        assert_eq!(
            decode_delta(&b.try_recv()?)?,
            vec![
                Left(1),
                Latency(2, 46),
                Joined(now[&4].0.clone()),
                Joined(now[&1].0.clone())
            ]
        );
        assert_eq!(caught_up.recipients.len(), 2);
        assert!(caught_up.dirty.is_empty());
        Ok(())
    }

    #[test]
    fn password_failures_expire_and_only_limit_the_source() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let log = Journal::open(tmp.path(), "127.0.0.1:2304".parse()?)?;
        let mut attempts = PasswordAttempts::default();
        let ip = IpAddr::from([127, 0, 0, 1]);
        let now = Instant::now();
        for _ in 0..4 {
            assert!(attempts.verify(ip, "pw", "no", now, &log).is_err());
        }
        attempts.verify(ip, "pw", "pw", now, &log)?;
        assert!(attempts.0.is_empty());
        for _ in 0..5 {
            assert!(attempts.verify(ip, "pw", "no", now, &log).is_err());
        }
        assert!(
            attempts
                .verify(ip, "pw", "pw", now + Duration::from_secs(599), &log)
                .is_err()
        );
        attempts.verify(IpAddr::from([127, 0, 0, 2]), "pw", "pw", now, &log)?;
        attempts.verify(ip, "pw", "pw", now + Duration::from_secs(600), &log)?;
        log.finish();
        let mut entries = String::new();
        for file in std::fs::read_dir(tmp.path().join("logs"))? {
            entries.push_str(&std::fs::read_to_string(file?.path())?);
        }
        assert_eq!(
            entries
                .matches("临时封禁 IP=127.0.0.1 范围=服务器密码 时长=600秒")
                .count(),
            1
        );
        Ok(())
    }
    #[test]
    fn failed_registry_writes_restore_member_state() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut registry = Registry::load(tmp.path())?;
        let mut auth = Auth {
            net: registry.net.id,
            device: [1; 16],
            token: [2; 32],
            name: "A".into(),
            admin: String::new(),
            password: String::new(),
        };
        registry.register(&auth)?;
        // A directory cannot be replaced by the JSON file.
        registry.path = tmp.path().join("networks");
        assert!(registry.ban(auth.device).is_err());
        assert!(registry.net.members[0].enabled);
        auth.device = [3; 16];
        assert!(registry.register(&auth).is_err());
        assert_eq!(registry.net.members.len(), 1);
        assert_eq!(registry.net.members[0].device, [1; 16]);
        Ok(())
    }

    #[test]
    fn pending_addresses_are_unique_and_released_on_abort() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let registry = Registry::load(tmp.path())?;
        let hub = Arc::new(Hub {
            net: registry.net.id,
            registry: Mutex::new(registry),
            routes: Mutex::new(Routes::default()),
            cfg: Settings {
                max_members: 2,
                ..Settings::default()
            },
            log: Arc::new(Journal::open(tmp.path(), "127.0.0.1:0".parse()?)?),
        });
        let auth = |n| Auth {
            net: hub.net,
            device: [n; 16],
            token: [n; 32],
            name: n.to_string(),
            password: String::new(),
            admin: String::new(),
        };
        let source = IpAddr::from([127, 0, 0, 1]);
        let a = hub.admit(&auth(1), true, source)?;
        let b = hub.admit(&auth(2), true, source)?;
        assert_eq!((a.ip, b.ip), (1, 2));
        assert!(hub.admit(&auth(3), true, source).is_err());
        drop(a);
        let c = hub.admit(&auth(3), true, source)?;
        assert_eq!(c.ip, 1);
        drop(b);
        assert_eq!(hub.admit(&auth(1), false, source)?.ip, 2);
        drop(c);
        assert!(hub.routes.lock().unwrap().pending.is_empty());
        hub.log.finish();
        Ok(())
    }
}

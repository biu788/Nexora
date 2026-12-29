use anyhow::{Result, bail, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use quinn::{RecvStream, SendStream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{fmt, net::Ipv4Addr, str::FromStr};
pub const DEFAULT_PORT: u16 = 2304;
pub const PROTOCOL_VERSION: &str = "6";
pub const MTU: usize = 1200;
pub const DATAGRAM_HEADER: usize = 4;
pub const WIRE: usize = DATAGRAM_HEADER + MTU;
pub const QUEUE_SIZE: usize = 128;
pub(crate) const DISCONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
pub const PACKET_TTL: std::time::Duration = std::time::Duration::from_millis(50);
pub const DATA: u8 = 1;
pub const REPORT: u8 = 2;
pub const HELLO: u8 = 1;
pub const OFFER: u8 = 2;
pub const JOIN: u8 = 3;
pub const LOGIN: u8 = 4;
pub const ACCEPT: u8 = 5;
pub const READY: u8 = 6;
pub const ONLINE: u8 = 7;
pub const MEMBER_DELTA: u8 = 12;
pub const MODERATE: u8 = 10;
pub const RESULT: u8 = 11;
pub const REPLACED: u32 = 42;
pub const KICKED: u32 = 43;
pub const BANNED: u32 = 44;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Kick,
    Ban,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct Command {
    pub action: Action,
    pub ip: u8,
    pub session: Id,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Details {
    pub source: std::net::Ipv4Addr,
    pub session: Id,
}

pub const ERROR: u8 = 255;
pub type Id = [u8; 16];
/// The session address is an offset from the configured network address.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Subnet(ipnet::Ipv4Net);

impl Default for Subnet {
    fn default() -> Self {
        Self(ipnet::Ipv4Net::new_assert(Ipv4Addr::new(10, 1, 0, 0), 24))
    }
}
impl FromStr for Subnet {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self> {
        let net: ipnet::Ipv4Net = value
            .parse()
            .map_err(|_| anyhow::anyhow!("网段格式应为 IPv4 CIDR，例如 10.1.0.0/24"))?;
        ensure!(
            net.addr() == net.network(),
            "请使用网络地址 {}/{}",
            net.network(),
            net.prefix_len()
        );
        ensure!(
            net.prefix_len() <= 30 && net.network().is_private() && net.broadcast().is_private(),
            "网段须完全位于私有 IPv4 地址范围内，并至少容纳两台设备"
        );
        Ok(Self(net))
    }
}
impl TryFrom<String> for Subnet {
    type Error = anyhow::Error;
    fn try_from(value: String) -> Result<Self> {
        value.parse()
    }
}
impl From<Subnet> for String {
    fn from(value: Subnet) -> Self {
        value.to_string()
    }
}
impl fmt::Display for Subnet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl Subnet {
    pub fn prefix(self) -> u8 {
        self.0.prefix_len()
    }
    pub fn capacity(self) -> u8 {
        (u32::from(self.0.hostmask()) - 1).min(254) as u8
    }
    pub fn contains(self, address: Ipv4Addr) -> bool {
        self.0.contains(&address)
    }
    pub fn address(self, id: u8) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.0.network()) + u32::from(id))
    }
    pub fn overlaps_route(self, addr: u32, prefix: u8) -> bool {
        let n = prefix.min(self.prefix());
        n != 0 && (addr ^ u32::from(self.0.network())) >> (32 - n) == 0
    }
    fn member(self, address: Ipv4Addr) -> Option<u8> {
        let offset = u32::from(address).checked_sub(u32::from(self.0.network()))?;
        (1..=u32::from(self.capacity()))
            .contains(&offset)
            .then_some(offset as u8)
    }
}
// The sender borrows its login fields. The receiver owns the decoded strings.
#[derive(Serialize, Deserialize)]
pub struct Auth<S = String> {
    pub net: Id,
    pub device: Id,
    pub token: [u8; 32],
    pub name: S,
    pub password: S,
    pub admin: S,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub name: String,
    pub ip: u8,
    pub ms: Option<u32>,
    pub loss_tenths: Option<u16>,
    pub details: Option<Details>,
}
/// Applied in order on the reliable control stream. Leaves precede joins so
/// an address can be reused within the same batch.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub enum MemberChange {
    Left(u8),
    Joined(Peer),
    Latency(u8, u32),
    Loss(u8, Option<u16>),
    Source(u8, Ipv4Addr),
}

#[derive(Serialize, Deserialize)]
pub struct Offer {
    pub net: Id,
    pub subnet: Subnet,
    pub mtu: u16,
}
#[derive(Serialize, Deserialize)]
pub struct Grant {
    pub sid: Id,
    pub ip: u8,
    pub admin: bool,
}
pub struct Frame {
    pub kind: u8,
    pub id: u64,
    body: Vec<u8>,
}
impl Frame {
    pub fn parse<T: DeserializeOwned>(&self, kind: u8, id: u64) -> Result<T> {
        ensure!(self.kind == kind && self.id == id, "控制消息顺序错误");
        self.decode_body()
    }

    pub(crate) fn decode_body<T: DeserializeOwned>(&self) -> Result<T> {
        let (obj, extra) = postcard::take_from_bytes(&self.body)?;
        ensure!(extra.is_empty(), "控制消息格式错误");
        Ok(obj)
    }
}
fn write_frame(mut buf: BytesMut, kind: u8, id: u64, body: &impl Serialize) -> Result<BytesMut> {
    buf.clear();
    buf.put_u32(0);
    buf.put_u8(1);
    buf.put_u8(kind);
    buf.put_u16(0);
    buf.put_u64(id);
    let mut buf = postcard::to_extend(body, buf)?;
    let len = buf.len() - 4;
    ensure!(len <= 65536, "控制消息过大");
    buf[..4].copy_from_slice(&(len as u32).to_be_bytes());
    Ok(buf)
}
pub(crate) fn encode_frame(kind: u8, id: u64, body: &impl Serialize) -> Result<Bytes> {
    Ok(write_frame(BytesMut::with_capacity(128), kind, id, body)?.freeze())
}
pub(crate) fn encode_frame_with_buffer(
    kind: u8,
    id: u64,
    body: &impl Serialize,
    scratch: &mut BytesMut,
) -> Result<Bytes> {
    *scratch = write_frame(std::mem::take(scratch), kind, id, body)?;
    // Queued deltas outlive this scratch buffer, even across role changes.
    Ok(Bytes::copy_from_slice(scratch))
}
pub async fn send(s: &mut SendStream, kind: u8, id: u64, body: &impl Serialize) -> Result<()> {
    s.write_chunk(encode_frame(kind, id, body)?).await?;
    Ok(())
}
pub async fn recv(r: &mut RecvStream) -> Result<Frame> {
    let mut h = [0u8; 16];
    r.read_exact(&mut h).await?;
    let len = u32::from_be_bytes(h[..4].try_into()?);
    ensure!(
        (12..=65536).contains(&len) && h[4] == 1 && h[6..8] == [0, 0],
        "无效控制帧"
    );
    let mut body = vec![0; len as usize - 12];
    r.read_exact(&mut body).await?;
    Ok(Frame {
        kind: h[5],
        id: u64::from_be_bytes(h[8..].try_into()?),
        body,
    })
}
pub fn valid_name(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 64 && !value.chars().any(char::is_control)
}
// Both datagrams start with version, kind and two reserved bytes. Only
// reports need a sequence number to reject older, reordered samples.
#[derive(Debug, PartialEq, Eq)]
pub enum Datagram<'a> {
    Data(&'a [u8]),
    Report { seq: u64, metrics: Metrics },
}

pub fn data_packet(payload: &[u8]) -> Bytes {
    let mut v = BytesMut::with_capacity(DATAGRAM_HEADER + payload.len());
    v.extend_from_slice(&[1, DATA, 0, 0]);
    v.extend_from_slice(payload);
    v.freeze()
}

pub fn unpack(b: &[u8]) -> Option<Datagram<'_>> {
    match b {
        [1, DATA, 0, 0, payload @ ..] if (20..=MTU).contains(&payload.len()) => {
            Some(Datagram::Data(payload))
        }
        [1, REPORT, 0, 0, body @ ..] if body.len() == 14 => Some(Datagram::Report {
            seq: u64::from_be_bytes(body[..8].try_into().ok()?),
            metrics: Metrics::decode(&body[8..])?,
        }),
        _ => None,
    }
}
/// Client to relay only. The connection identifies the reporting member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub ms: u32,
    pub loss_tenths: Option<u16>,
}
impl Metrics {
    pub fn encode(self, seq: u64) -> Bytes {
        let mut v = BytesMut::with_capacity(DATAGRAM_HEADER + 8 + 6);
        v.extend_from_slice(&[1, REPORT, 0, 0]);
        v.put_u64(seq);
        v.put_u32(self.ms);
        v.put_u16(self.loss_tenths.unwrap_or(u16::MAX));
        v.freeze()
    }
    pub fn decode(data: &[u8]) -> Option<Self> {
        let ms = u32::from_be_bytes(data.get(..4)?.try_into().ok()?);
        let loss_tenths = match u16::from_be_bytes(data[4..].try_into().ok()?) {
            u16::MAX => None,
            n @ 0..=1000 => Some(n),
            _ => return None,
        };
        Some(Self { ms, loss_tenths })
    }
    pub fn apply(self, peer: &mut Peer) {
        peer.ms = Some(self.ms);
        peer.loss_tenths = self.loss_tenths;
    }
}

pub fn route(subnet: Subnet, ip: &[u8]) -> Option<(u8, u8)> {
    if !(20..=MTU).contains(&ip.len())
        || ip[0] != 0x45
        || u16::from_be_bytes([ip[2], ip[3]]) as usize != ip.len()
        || ip[6] & 0xbf != 0
        || ip[7] != 0
        || ip[8] == 0
    {
        return None;
    }
    let src = subnet.member(Ipv4Addr::new(ip[12], ip[13], ip[14], ip[15]))?;
    let target = Ipv4Addr::new(ip[16], ip[17], ip[18], ip[19]);
    let dst = if target == Ipv4Addr::BROADCAST || target == subnet.0.broadcast() {
        255
    } else {
        subnet.member(target)?
    };
    if dst == src || dst == 255 && ip[9] != 17 {
        return None;
    }
    Some((src, dst))
}
pub fn address(raw: &str) -> Result<(String, u16)> {
    let s = raw.trim();
    let (host, port) = match s.split_once(':') {
        Some((h, p)) => (h, p.parse::<u16>()?),
        None => (s, DEFAULT_PORT),
    };
    if host.is_empty()
        || host.len() > 253
        || port == 0
        || !host
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || v == b'-' || v == b'.')
    {
        bail!("请输入 IPv4 或域名，可附带端口")
    }
    Ok((host.to_ascii_lowercase(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_login_preserves_wire_format() -> Result<()> {
        let auth = Auth {
            net: [1; 16],
            device: [2; 16],
            token: [3; 32],
            name: "玩家",
            password: " pw ",
            admin: "key",
        };
        let frame = encode_frame(LOGIN, 2, &auth)?;
        // The original wire order is fixed, independent of the Rust field types.
        let body = postcard::to_allocvec(&(
            auth.net,
            auth.device,
            auth.token,
            auth.name.to_owned(),
            auth.password.to_owned(),
            auth.admin.to_owned(),
        ))?;
        assert_eq!(&frame[..4], &((body.len() + 12) as u32).to_be_bytes());
        assert_eq!(&frame[4..8], &[1, 4, 0, 0]);
        assert_eq!(&frame[8..16], &2u64.to_be_bytes());
        assert_eq!(&frame[16..], body);
        let decoded: Auth = postcard::from_bytes(&frame[16..])?;
        assert_eq!(decoded.name, auth.name);
        assert_eq!(decoded.password, auth.password);
        assert_eq!(decoded.admin, auth.admin);
        Ok(())
    }

    #[test]
    fn control_frame_limits_and_scratch_reuse() -> Result<()> {
        // A vector this long has a three-byte postcard length prefix.
        let mut body = vec![0x5au8; 65524 - 3];
        let full = encode_frame(ONLINE, 3, &body)?;
        assert_eq!(full.len(), 65536 + 4);
        body.push(0);
        assert!(encode_frame(ONLINE, 3, &body).is_err());
        let mut scratch = BytesMut::new();
        let delta = [MemberChange::Latency(3, 42)];
        let queued = encode_frame_with_buffer(MEMBER_DELTA, 0, &delta, &mut scratch)?;
        let empty = encode_frame_with_buffer(HELLO, 1, &(), &mut scratch)?;
        assert_eq!(empty.len(), 16);
        assert_eq!(empty, encode_frame(HELLO, 1, &())?);
        assert_eq!(queued, encode_frame(MEMBER_DELTA, 0, &delta)?);
        Ok(())
    }
}

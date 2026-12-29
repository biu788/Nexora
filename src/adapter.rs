//! Only the virtual interface created in this session is configured.
use crate::{
    packets,
    protocol::{MTU, Subnet, route},
    store::{digest, hex},
};
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use libloading::os::windows::{LOAD_LIBRARY_SEARCH_SYSTEM32, Library};
use std::{io, path::Path, ptr, slice, sync::Arc, thread, time::Instant};
use windows_sys::Win32::{
    Foundation::*,
    NetworkManagement::{IpHelper::*, Ndis::NET_LUID_LH},
    Networking::WinSock::*,
    System::Threading::WaitForSingleObject,
};

pub struct Port {
    pub ip: u8,
    pub subnet: Subnet,
    pub(crate) rx: packets::Receiver,
    pub inject: Box<dyn Fn(Bytes) -> Result<()> + Send + Sync>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Port {
    // The QUIC client and the elevated worker each validate their own input.
    pub(crate) fn accepts_inbound(&self, packet: &[u8]) -> bool {
        route(self.subnet, packet)
            .is_some_and(|(from, to)| from != self.ip && (to == self.ip || to == 255))
    }

    pub(crate) fn accepts_outbound(&self, packet: &[u8]) -> bool {
        route(self.subnet, packet).is_some_and(|(from, _)| from == self.ip)
    }

    pub(crate) fn bridge(
        subnet: Subnet,
        ip: u8,
        rx: packets::Receiver,
        tx: packets::Sender,
    ) -> Self {
        Self {
            subnet,
            ip,
            rx,
            inject: Box::new(move |p| {
                tx.push((packets::now(), p));
                Ok(())
            }),
            worker: None,
        }
    }

    pub fn memory(
        subnet: Subnet,
        ip: u8,
        rx: async_channel::Receiver<(Instant, Bytes)>,
        tx: async_channel::Sender<Bytes>,
    ) -> Self {
        let (feed, input) = packets::channel();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = feed.closed() => break,
                    result = rx.recv() => {
                        let Ok((at, packet)) = result else { break };
                        let ticks = packets::now();
                        feed.push((ticks.saturating_sub((at.elapsed().as_nanos()/100) as u64),packet));
                    }
                }
            }
        });
        Self {
            subnet,
            ip,
            rx: input,
            inject: Box::new(move |p| {
                if let Err(async_channel::TrySendError::Full(_)) = tx.try_send(p) {
                    packets::add_drops(0, 1);
                }
                Ok(())
            }),
            worker: None,
        }
    }
}
impl Drop for Port {
    fn drop(&mut self) {
        self.rx.close();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

type H = HANDLE;
type Close = unsafe extern "system" fn(H);
struct Api {
    create: unsafe extern "system" fn(*const u16, *const u16, *const windows_sys::core::GUID) -> H,
    close: Close,
    luid: unsafe extern "system" fn(H, *mut NET_LUID_LH),
    start: unsafe extern "system" fn(H, u32) -> H,
    end: Close,
    event: unsafe extern "system" fn(H) -> H,
    read: unsafe extern "system" fn(H, *mut u32) -> *mut u8,
    release: unsafe extern "system" fn(H, *const u8),
    alloc: unsafe extern "system" fn(H, u32) -> *mut u8,
    send: unsafe extern "system" fn(H, *const u8),
    _dll: Library,
}
impl Api {
    fn load(path: &Path) -> Result<Self> {
        use std::{fs::OpenOptions, io::Read, os::windows::fs::OpenOptionsExt};
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)
            .context("找不到或无法打开 wintun.dll")?;
        let mut b = Vec::new();
        file.read_to_end(&mut b)?;
        ensure!(
            hex(&digest(&b)) == include_str!("../build/wintun-amd64.sha256").trim(),
            "wintun.dll 校验失败"
        );
        // Signatures follow wintun.h 0.14.1. Keep the library alive with its symbols.
        unsafe {
            let dll = Library::load_with_flags(path, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            Ok(Self {
                create: *dll.get(b"WintunCreateAdapter")?,
                close: *dll.get(b"WintunCloseAdapter")?,
                luid: *dll.get(b"WintunGetAdapterLUID")?,
                start: *dll.get(b"WintunStartSession")?,
                end: *dll.get(b"WintunEndSession")?,
                event: *dll.get(b"WintunGetReadWaitEvent")?,
                read: *dll.get(b"WintunReceivePacket")?,
                release: *dll.get(b"WintunReleaseReceivePacket")?,
                alloc: *dll.get(b"WintunAllocateSendPacket")?,
                send: *dll.get(b"WintunSendPacket")?,
                _dll: dll,
            })
        }
    }
}
struct Tun {
    api: Api,
    adapter: H,
    session: H,
}
// Wintun permits concurrent reads and writes. No handle outlives the last Arc.
unsafe impl Send for Tun {}
unsafe impl Sync for Tun {}
impl Drop for Tun {
    fn drop(&mut self) {
        unsafe {
            if !self.session.is_null() {
                (self.api.end)(self.session);
            }
            (self.api.close)(self.adapter);
        }
    }
}
fn ok(n: u32) -> Result<()> {
    if n != 0 {
        Err(io::Error::from_raw_os_error(n as i32).into())
    } else {
        Ok(())
    }
}
fn check_routes(subnet: Subnet) -> Result<()> {
    unsafe {
        let mut table = ptr::null_mut();
        ok(GetIpForwardTable2(AF_INET, &mut table))?;
        let routes = slice::from_raw_parts(
            ptr::addr_of!((*table).Table).cast::<MIB_IPFORWARD_ROW2>(),
            (*table).NumEntries as usize,
        );
        let conflict = routes.iter().any(|r| {
            let dest = r.DestinationPrefix;
            let addr = u32::from_be(dest.Prefix.Ipv4.sin_addr.S_un.S_addr);
            subnet.overlaps_route(addr, dest.PrefixLength)
        });
        FreeMibTable(table.cast());
        ensure!(!conflict, "{subnet} 与已有网络路由冲突");
    }
    Ok(())
}
fn configure(adapter: &Tun, subnet: Subnet, ip: u8) -> Result<()> {
    unsafe {
        let mut luid = NET_LUID_LH::default();
        (adapter.api.luid)(adapter.adapter, &mut luid);
        let mut iface = MIB_IPINTERFACE_ROW {
            Family: AF_INET,
            InterfaceLuid: luid,
            ..Default::default()
        };
        ok(GetIpInterfaceEntry(&mut iface))?;
        iface.NlMtu = MTU as u32;
        iface.SitePrefixLength = 0;
        iface.ForwardingEnabled = false;
        ok(SetIpInterfaceEntry(&mut iface))?;
        ok(GetIpInterfaceEntry(&mut iface))?;
        ensure!(iface.NlMtu == MTU as u32, "MTU 设置失败");
        let mut row = MIB_UNICASTIPADDRESS_ROW::default();
        InitializeUnicastIpAddressEntry(&mut row);
        row.InterfaceLuid = luid;
        row.OnLinkPrefixLength = subnet.prefix();
        row.DadState = IpDadStatePreferred;
        row.Address.Ipv4 = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_addr: u32::from_ne_bytes(subnet.address(ip).octets()),
                },
            },
            ..Default::default()
        };
        ok(CreateUnicastIpAddressEntry(&row))?;
        ok(GetUnicastIpAddressEntry(&mut row))?;
        ensure!(
            row.OnLinkPrefixLength == subnet.prefix(),
            "虚拟 IP 设置失败"
        );
    }
    Ok(())
}
impl Tun {
    fn pump(&self, tx: &packets::Sender) {
        unsafe {
            let event = (self.api.event)(self.session);
            while !tx.is_closed() {
                let mut n = 0;
                let data = (self.api.read)(self.session, &mut n);
                if data.is_null() {
                    if GetLastError() != ERROR_NO_MORE_ITEMS
                        || WaitForSingleObject(event, 150) == WAIT_FAILED
                    {
                        break;
                    }
                    continue;
                }
                if n <= MTU as u32 {
                    let buf = Bytes::copy_from_slice(slice::from_raw_parts(data, n as usize));
                    tx.push((packets::now(), buf));
                }
                (self.api.release)(self.session, data);
            }
        }
    }
    fn write(&self, b: &[u8]) -> Result<()> {
        ensure!(b.len() <= MTU);
        unsafe {
            let buf = (self.api.alloc)(self.session, b.len() as u32);
            if buf.is_null() {
                if GetLastError() == ERROR_BUFFER_OVERFLOW {
                    packets::add_drops(0, 1);
                    return Ok(());
                }
                bail!(io::Error::last_os_error())
            }
            ptr::copy_nonoverlapping(b.as_ptr(), buf, b.len());
            (self.api.send)(self.session, buf);
        }
        Ok(())
    }
}
/// Check the packaged driver and its entry points without opening a network adapter.
pub fn check_library(dir: &Path) -> Result<()> {
    Api::load(&dir.join("wintun.dll")).map(drop)
}

pub fn open(dir: &Path, subnet: Subnet, ip: u8) -> Result<Port> {
    ensure!((1..=subnet.capacity()).contains(&ip), "虚拟 IP 无效");
    check_routes(subnet)?;
    let api = Api::load(&dir.join("wintun.dll"))?;
    let name: Vec<_> = "Nexora".encode_utf16().chain([0]).collect();
    let adapter = unsafe { (api.create)(name.as_ptr(), name.as_ptr(), ptr::null()) };
    if adapter.is_null() {
        return Err(io::Error::last_os_error()).context("无法创建虚拟网卡，请以管理员身份运行");
    }
    let mut tun = Tun {
        api,
        adapter,
        session: ptr::null_mut(),
    };
    configure(&tun, subnet, ip).context("无法配置虚拟 IPv4")?;
    tun.session = unsafe { (tun.api.start)(adapter, 0x400000) };
    if tun.session.is_null() {
        bail!(io::Error::last_os_error())
    }
    let tun = Arc::new(tun);
    let reader = tun.clone();
    let (tx, rx) = packets::channel();
    let worker = thread::Builder::new()
        .name("wintun".into())
        .spawn(move || reader.pump(&tx))?;
    Ok(Port {
        subnet,
        ip,
        rx,
        inject: Box::new(move |b| tun.write(&b)),
        worker: Some(worker),
    })
}

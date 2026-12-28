//! Keep the interactive process at the desktop's normal integrity level.
//! Only the short-lived Wintun owner requests UAC. It receives no credentials,
//! commands, filesystem paths, external addresses or server control frames.
use crate::{
    adapter::{self, Port},
    packets,
    protocol::{MTU, Subnet},
};
use anyhow::{Context, Result, bail, ensure};
use bytes::{Buf, Bytes};
use std::{
    env, io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions},
    time::timeout,
};
use windows_sys::Win32::{
    System::{
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        Threading::*,
    },
    UI::{Shell::*, WindowsAndMessaging::SW_HIDE},
};

fn pipe_name(id: u128) -> String {
    format!(r"\\.\pipe\Nexora-Wintun-{id:032x}")
}
fn listener(id: u128) -> io::Result<NamedPipeServer> {
    ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .max_instances(1)
        .create(pipe_name(id))
}

fn launch(id: u128, subnet: Subnet, ip: u8) -> Result<OwnedHandle> {
    let exe: Vec<_> = env::current_exe()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let args: Vec<_> = format!("--wintun {} {id} {ip} {subnet}", std::process::id())
        .encode_utf16()
        .chain([0])
        .collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows_sys::core::w!("runas"),
        lpFile: exe.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return Err(io::Error::last_os_error())
                .context("未能获得虚拟网卡授权，请允许 Windows 提示后重试");
        }
        ensure!(!info.hProcess.is_null(), "无法启动虚拟网卡进程");
        Ok(OwnedHandle::from_raw_handle(info.hProcess))
    }
}

fn validate_client(pipe: &NamedPipeServer, child: &OwnedHandle) -> Result<()> {
    let mut pid = 0;
    unsafe {
        ensure!(
            GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) != 0
                && pid != 0
                && pid == GetProcessId(child.as_raw_handle()),
            "网卡进程验证失败"
        );
    }
    Ok(())
}

fn validate_parent(pipe: &NamedPipeClient, parent: u32) -> Result<()> {
    let mut pid = 0;
    unsafe {
        ensure!(
            GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) != 0 && pid == parent,
            "网卡请求来源无效"
        );
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        ensure!(!handle.is_null(), "无法核对主程序");
        let handle = OwnedHandle::from_raw_handle(handle);
        let mut path = vec![0u16; 32768];
        let mut n = path.len() as u32;
        ensure!(
            QueryFullProcessImageNameW(handle.as_raw_handle(), 0, path.as_mut_ptr(), &mut n) != 0
                && env::current_exe()?
                    .as_os_str()
                    .encode_wide()
                    .eq(path[..n as usize].iter().copied()),
            "主程序路径不一致"
        );
    }
    Ok(())
}

// A single write per packet, with a bounded length prefix. Keep reader and
// writer futures alive across unrelated traffic to avoid losing partial reads.
async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    at: u64,
    packet: &[u8],
) -> io::Result<()> {
    let mut buf = [0u8; MTU + 10];
    if packet.len() > MTU {
        return Err(io::ErrorKind::InvalidData.into());
    }
    buf[..2].copy_from_slice(&(packet.len() as u16).to_be_bytes());
    buf[2..10].copy_from_slice(&at.to_be_bytes());
    buf[10..10 + packet.len()].copy_from_slice(packet);
    writer.write_all(&buf[..10 + packet.len()]).await
}

async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<packets::Packet> {
    let n = reader.read_u16().await? as usize;
    if n > MTU {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let at = reader.read_u64().await?;
    let mut buf = vec![0u8; n];
    reader.read_exact(&mut buf).await?;
    Ok((at, Bytes::from(buf)))
}

fn front(pipe: NamedPipeServer, subnet: Subnet, ip: u8) -> Port {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let (out, rx) = packets::channel();
    let (tx, input) = packets::channel();
    tokio::spawn(async move {
        let read = async {
            while let Ok((at, packet)) = read_frame(&mut reader).await {
                if at == 0 && packet.len() == 16 {
                    let mut counts = &packet[..];
                    packets::add_drops(counts.get_u64(), counts.get_u64());
                } else {
                    out.push((at, packet));
                }
            }
        };
        let write = async {
            while let Ok((at, packet)) = input.recv().await {
                if write_frame(&mut writer, at, &packet).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {_=read=>{},_=write=>{},_=out.closed()=>{}}
    });
    Port::bridge(subnet, ip, rx, tx)
}

async fn serve(pipe: NamedPipeClient, port: Port) -> Result<()> {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    // Empty status frame signals that the virtual interface is ready.
    write_frame(&mut writer, 0, &[]).await?;
    let push = async {
        loop {
            let (at, packet) = read_frame(&mut reader).await?;
            if packets::valid(at) && port.accepts_inbound(&packet) {
                (port.inject)(packet)?;
            }
        }
    };
    let pull = async {
        // Only the normal client writes logs. Zero timestamps identify local diagnostics.
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                result = port.rx.recv() => {
                    let (at, packet) = result?;
                    if port.accepts_outbound(&packet) {
                        write_frame(&mut writer, at, &packet).await?;
                    }
                }
                _ = tick.tick() => {
                    let (expired, full) = packets::take_drops();
                    if expired != 0 || full != 0 {
                        let mut counts = [0; 16];
                        counts[..8].copy_from_slice(&expired.to_be_bytes());
                        counts[8..].copy_from_slice(&full.to_be_bytes());
                        write_frame(&mut writer, 0, &counts).await?;
                    }
                }
            }
        }
    };
    tokio::select! {r=push=>r,r=pull=>r}
}

/// Called from the existing blocking adapter factory, never the GPUI thread.
pub fn open(dir: &Path, subnet: Subnet, ip: u8) -> Result<Port> {
    if unsafe { IsUserAnAdmin() } != 0 {
        return adapter::open(dir, subnet, ip);
    }
    adapter::check_library(dir)?;
    let id = rand::random::<u128>();
    let mut pipe = listener(id)?;
    let child = launch(id, subnet, ip)?;
    tokio::runtime::Handle::current().block_on(async {
        timeout(Duration::from_secs(8), pipe.connect())
            .await
            .context("等待网卡进程超时")??;
        validate_client(&pipe, &child)?;
        let (_, status) = timeout(Duration::from_secs(15), read_frame(&mut pipe))
            .await
            .context("等待网卡初始化超时")??;
        if !status.is_empty() {
            bail!("{}", String::from_utf8_lossy(&status));
        }
        Ok(front(pipe, subnet, ip))
    })
}

pub fn run_worker() -> Result<()> {
    let mut args = env::args().skip(2);
    let pid = args.next().context("missing pid")?.parse::<u32>()?;
    let id = args.next().context("missing id")?.parse::<u128>()?;
    let ip = args.next().context("missing ip")?.parse::<u8>()?;
    let subnet = args.next().context("missing subnet")?.parse::<Subnet>()?;
    ensure!(
        (1..=subnet.capacity()).contains(&ip)
            && args.next().is_none()
            && unsafe { IsUserAnAdmin() } != 0,
        "invalid adapter parameters"
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            // Identification only. The local pipe server cannot impersonate the worker.
            let mut pipe = ClientOptions::new().open(pipe_name(id))?;
            validate_parent(&pipe, pid)?;
            match adapter::open(&crate::store::base()?, subnet, ip) {
                Ok(port) => serve(pipe, port).await,
                Err(e) => {
                    write_frame(&mut pipe, 0, e.to_string().as_bytes()).await?;
                    Err(e)
                }
            }
        })
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn packet(src: u8, dst: u8) -> Bytes {
        let mut p = vec![0u8; MTU];
        p[0] = 0x45;
        p[2..4].copy_from_slice(&(MTU as u16).to_be_bytes());
        p[8] = 64;
        p[9] = 17;
        p[12..20].copy_from_slice(&[192, 168, 77, src, 192, 168, 77, dst]);
        p.into()
    }

    #[tokio::test]
    async fn local_pipe_checks_identity_and_direction_and_shuts_down() -> Result<()> {
        let id = rand::random::<u128>();
        let mut pipe = listener(id)?;
        let client = ClientOptions::new().open(pipe_name(id))?;
        pipe.connect().await?;
        let pid = std::process::id();
        validate_parent(&client, pid)?;
        assert!(validate_parent(&client, pid + 1).is_err());
        let process = unsafe {
            OwnedHandle::from_raw_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
        };
        validate_client(&pipe, &process)?;
        let (feed, rx) = async_channel::bounded(8);
        let (tx, see) = async_channel::bounded(8);
        let subnet = "192.168.77.0/24".parse()?;
        let task = tokio::spawn(serve(client, Port::memory(subnet, 1, rx, tx)));
        assert!(read_frame(&mut pipe).await?.1.is_empty());
        let bridge = front(pipe, subnet, 1);
        let limit = Duration::from_secs(3);
        feed.send((Instant::now(), packet(2, 1))).await?;
        feed.send((Instant::now() - crate::protocol::PACKET_TTL, packet(1, 3)))
            .await?;
        feed.send((Instant::now(), packet(1, 2))).await?;
        assert_eq!(timeout(limit, bridge.rx.recv()).await??.1, packet(1, 2));
        (bridge.inject)(packet(1, 2))?;
        (bridge.inject)(packet(3, 2))?;
        (bridge.inject)(packet(2, 1))?;
        (bridge.inject)(packet(2, 255))?;
        assert_eq!(timeout(limit, see.recv()).await??, packet(2, 1));
        assert_eq!(timeout(limit, see.recv()).await??, packet(2, 255));
        drop(bridge);
        let _ = timeout(limit, task).await??;
        assert!(see.is_closed());
        Ok(())
    }
}

#![windows_subsystem = "windows"]
use anyhow::Result;
use nexora::{relay, store, tray::Tray};

fn run(base: &std::path::Path, check: bool) -> Result<()> {
    let _lock = store::lock(base)?;
    let mut cfg: store::Settings = store::config(base)?;
    if check {
        cfg.listen = "127.0.0.1:0".parse()?;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _guard = runtime.enter();
    let subnet = cfg.subnet;
    let endpoint = relay::start(base, cfg)?;
    let result = if !check {
        Tray::server(
            base.to_owned(),
            endpoint.local_addr()?,
            endpoint.fingerprint.clone(),
            subnet,
        )
        .map(|tray| tray.run())
    } else {
        Ok(())
    };
    endpoint.close(0u32.into(), b"shutdown");
    runtime.block_on(async {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), endpoint.wait_idle()).await;
    });
    result
}
fn main() {
    let Ok(base) = store::base() else {
        std::process::exit(1)
    };
    let check = std::env::args().any(|a| a == "--check");
    if let Err(err) = run(&base, check) {
        let msg = format!("服务器启动或运行失败：{err:#}");
        let _ = nexora::daily_log::write(&base, msg.clone());
        if !check {
            use windows_sys::Win32::UI::WindowsAndMessaging::*;
            let message: Vec<u16> = msg.encode_utf16().chain([0]).collect();
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    windows_sys::core::w!("Nexora Server"),
                    MB_ICONERROR,
                );
            }
        }
        std::process::exit(1)
    }
}

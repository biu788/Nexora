pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub mod adapter;
pub mod adapter_worker;
pub mod client;
pub mod credentials;
pub mod daily_log;
mod packets;
pub mod protocol;
pub mod relay;
pub mod store;
pub mod transport;
pub mod tray;

/// NUL-terminated UTF-16 for Win32 text and paths.
pub fn wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    value.as_ref().encode_wide().chain([0]).collect()
}

#[test]
fn wide_preserves_windows_paths_and_terminates_text() {
    use std::os::windows::ffi::OsStringExt;
    let raw = [0x6e38, 0x620f, 0x005c, 0xd800];
    let path = std::ffi::OsString::from_wide(&raw);
    assert_eq!(wide(path), [0x6e38, 0x620f, 0x005c, 0xd800, 0]);
    assert_eq!(wide("游戏"), [0x6e38, 0x620f, 0]);
}

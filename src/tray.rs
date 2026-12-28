use anyhow::{Result, bail};
use std::{
    cell::{Cell, RefCell},
    io,
    net::SocketAddr,
    path::PathBuf,
    ptr::{null, null_mut},
    rc::Rc,
};
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};
const TRAY: u32 = WM_APP + 7;
const CLASS: *const u16 = windows_sys::core::w!("NexoraTrayWindow");
pub enum Action {
    Restore,
    Quit,
}
thread_local! {
 static SERVER:RefCell<Option<Rc<ServerMenu>>>=const{RefCell::new(None)};
 static CLIENT: RefCell<Option<async_channel::Sender<Action>>>=const{RefCell::new(None)};
 static TASKBAR:std::cell::Cell<u32>=const{std::cell::Cell::new(0)};
}
struct ServerMenu {
    base: PathBuf,
    address: SocketAddr,
    fingerprint: String,
    subnet: crate::protocol::Subnet,
    english: Cell<bool>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    english: bool,
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn server() -> Option<Rc<ServerMenu>> {
    SERVER.with_borrow(Clone::clone)
}
impl ServerMenu {
    fn t(&self, cn: &'static str, en: &'static str) -> &'static str {
        if self.english.get() { en } else { cn }
    }
    fn message(&self, h: HWND, msg: &str, flags: MESSAGEBOX_STYLE) {
        unsafe {
            MessageBoxW(
                h,
                wide(msg).as_ptr(),
                wide(self.t("Nexora 服务器", "Nexora Server")).as_ptr(),
                flags,
            );
        }
    }
    fn select(&self, h: HWND, id: i32) {
        match id {
            1 => {
                let hash = &self.fingerprint;
                self.message(
                    h,
                    &format!(
                        "Nexora Server {}\n{}  {}  UDP\n{}  {}\n\n{} SHA-256\n{}\n{}",
                        crate::VERSION,
                        self.t("监听地址", "Listening on"),
                        self.address,
                        self.t("虚拟网段", "Virtual network"),
                        self.subnet,
                        self.t("公钥", "Public key"),
                        &hash[..32],
                        &hash[32..]
                    ),
                    MB_ICONINFORMATION,
                );
            }
            2 | 3 => {
                use std::os::windows::ffi::OsStrExt;
                let folder = if id == 2 {
                    self.base.join("logs")
                } else {
                    self.base.clone()
                };
                let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
                let result = unsafe {
                    ShellExecuteW(
                        h,
                        windows_sys::core::w!("open"),
                        path.as_ptr(),
                        null(),
                        null(),
                        SW_SHOWNORMAL,
                    )
                };
                if result as isize <= 32 {
                    self.message(
                        h,
                        self.t("无法打开目录", "Could not open folder"),
                        MB_ICONERROR,
                    );
                }
            }
            4 => {
                let english = !self.english.get();
                if crate::store::write_json(
                    &self.base.join("server-ui.json"),
                    &Preference { english },
                )
                .is_ok()
                {
                    self.english.set(english);
                    notify(h, NIM_MODIFY);
                } else {
                    self.message(
                        h,
                        self.t("无法保存语言设置", "Could not save language"),
                        MB_ICONERROR,
                    );
                }
            }
            5 => unsafe {
                PostMessageW(h, WM_CLOSE, 0, 0);
            },
            _ => {}
        }
    }
}

fn post(a: Action) {
    CLIENT.with_borrow(|c| {
        if let Some(tx) = c {
            let _ = tx.try_send(a);
        }
    });
}
fn notify(hwnd: HWND, action: u32) -> bool {
    unsafe {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: LoadIconW(
                GetModuleHandleW(null()),
                std::ptr::without_provenance::<u16>(1),
            ),
            ..Default::default()
        };
        let tip = match server() {
            Some(s) => format!(
                "{} · UDP {} · {}",
                s.t("Nexora 服务器", "Nexora Server"),
                s.address.port(),
                s.t("运行中", "Running")
            ),
            None => "Nexora".into(),
        };
        let tip = wide(&tip);
        data.szTip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(action, &data) != 0
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        if msg != 0 && msg == TASKBAR.get() {
            notify(h, NIM_ADD);
            return 0;
        }
        if msg == TRAY {
            let client = CLIENT.with_borrow(Option::is_some);
            if client && l as u32 == WM_LBUTTONUP {
                post(Action::Restore);
            }
            if l as u32 == WM_RBUTTONUP || (!client && l as u32 == WM_LBUTTONUP) {
                let menu = CreatePopupMenu();
                if menu.is_null() {
                    return 0;
                }
                let add = |id, text: &str| {
                    AppendMenuW(menu, MF_STRING, id, wide(text).as_ptr());
                };
                let server = server();
                if let Some(s) = &server {
                    add(1, s.t("服务器信息", "Server info"));
                    add(2, s.t("打开日志文件夹", "Open logs folder"));
                    add(3, s.t("打开服务器目录", "Open server folder"));
                    add(4, s.t("English", "简体中文"));
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                    add(5, s.t("停止服务器并退出", "Stop server and exit"));
                } else {
                    add(1, "退出 Nexora");
                }
                let mut point = POINT::default();
                GetCursorPos(&mut point);
                SetForegroundWindow(h);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    0,
                    h,
                    null(),
                );
                DestroyMenu(menu);
                PostMessageW(h, WM_NULL, 0, 0);
                if let Some(s) = server {
                    s.select(h, cmd);
                } else if client && cmd == 1 {
                    post(Action::Quit);
                }
            }
            return 0;
        }
        if msg == WM_CLOSE {
            DestroyWindow(h);
            return 0;
        }
        if msg == WM_DESTROY {
            notify(h, NIM_DELETE);
            if CLIENT.with_borrow(Option::is_none) {
                PostQuitMessage(0)
            }
            return 0;
        }
        DefWindowProcW(h, msg, w, l)
    }
}
pub struct Tray(HWND);
impl Tray {
    pub fn server(
        base: PathBuf,
        address: SocketAddr,
        fingerprint: String,
        subnet: crate::protocol::Subnet,
    ) -> Result<Self> {
        let english = crate::store::json::<Preference>(&base.join("server-ui.json"))?
            .is_some_and(|p| p.english);
        SERVER.set(Some(Rc::new(ServerMenu {
            base,
            address,
            fingerprint,
            subnet,
            english: Cell::new(english),
        })));
        Self::new(None)
    }
    pub fn new(client: Option<async_channel::Sender<Action>>) -> Result<Self> {
        unsafe {
            let inst = GetModuleHandleW(null());
            CLIENT.set(client);
            TASKBAR.set(RegisterWindowMessageW(windows_sys::core::w!(
                "TaskbarCreated"
            )));
            let class = WNDCLASSW {
                lpszClassName: CLASS,
                hInstance: inst,
                lpfnWndProc: Some(proc),
                ..Default::default()
            };
            RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                0,
                CLASS,
                CLASS,
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                inst,
                null(),
            );
            if hwnd.is_null() {
                bail!(io::Error::last_os_error())
            }
            let tray = Self(hwnd);
            if !notify(hwnd, NIM_ADD) {
                bail!("系统托盘不可用")
            }
            Ok(tray)
        }
    }
    pub fn run(&self) {
        unsafe {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
        CLIENT.set(None);
        SERVER.set(None);
    }
}

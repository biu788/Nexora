#![windows_subsystem = "windows"]
mod art;
mod button_content;
mod controls;
mod cues;
mod mesh;
mod native;
mod views;
use anyhow::{Context as _, Result};
use controls::{Colors, Style, button, col, icon, label, quality, row};
use gpui::{prelude::*, *};
use gpui_component::{
    Root, Theme, ThemeMode,
    input::{Input, InputEvent, InputState},
};
use mesh::Mesh;
use nexora::credentials::Credentials;
use nexora::protocol::{Action as Moderation, Command, Details, Peer};
use nexora::{
    client::{self, CancellationToken, Snapshot},
    store::{self, Preferences},
    tray::{Action, Tray},
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{net::Ipv4Addr, path::PathBuf, ptr::null_mut, sync::Arc, time::Duration};
use windows_sys::Win32::{
    Foundation::HWND, Graphics::Dwm::*, System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

fn hwnd(w: &Window) -> HWND {
    if let Ok(h) = HasWindowHandle::window_handle(w)
        && let RawWindowHandle::Win32(raw) = h.as_raw()
    {
        return raw.hwnd.get() as HWND;
    }
    null_mut()
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn warn(text: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            windows_sys::core::w!("Nexora"),
            MB_ICONERROR,
        );
    }
}
#[derive(Clone, Copy)]
enum Cmd {
    Minimize,
    Maximize,
    Close,
    Connect,
    Settings,
    General,
    About,
    Dismiss,
    Admin,
    ForgetKey,
    ForgetPassword,
    Light(bool),
    English(bool),
    ToTray,
    Copy(u8),
    Inspect(u8),
    CopySource,
    Confirm(Moderation),
    Submit,
    Back,
    CloseMember,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyNotice {
    Virtual(Ipv4Addr),
    Source,
    Failed,
    SaveFailed,
    PasswordSaveFailed,
}
struct MemberDialog {
    virtual_ip: Ipv4Addr,
    ip: u8,
    name: SharedString,
    details: Details,
    confirm: Option<Moderation>,
    busy: bool,
    message: String,
}
impl MemberDialog {
    fn refresh(&mut self, state: &Snapshot) {
        if self.busy {
            return;
        }
        // The nickname and virtual IP are fixed for a session.
        match state.peers.by_ip(self.ip).and_then(|p| p.details) {
            Some(details) if details.session == self.details.session => {
                if self.details.source != details.source {
                    self.details.source = details.source;
                }
            }
            _ if self.message.is_empty() => {
                self.message = "用户已离线或重新登录".into();
                self.confirm = None;
            }
            _ => {}
        }
    }
}
struct Nexora {
    cues: cues::Player,
    dialog_focus: FocusHandle,
    member: Option<MemberDialog>,
    region: Option<(i32, i32, i32, i32)>,
    edge_scale: f32,
    dir: PathBuf,
    prefs: Preferences,
    saved_prefs: Preferences,
    rt: tokio::runtime::Handle,
    address: Entity<InputState>,
    server: Option<Arc<Credentials>>,
    nick: Entity<InputState>,
    password: Entity<InputState>,
    password_saved: bool,
    key: Entity<InputState>,
    remembered: bool,
    expanded: bool,
    settings: bool,
    about: bool,
    hidden: bool,
    session: Option<CancellationToken>,
    snapshot: Option<Snapshot>,
    error: String,
    copied: Option<CopyNotice>,
    copy_timer: Option<Task<()>>,
    mesh: Entity<Mesh>,
    tray: Option<Tray>,
}
impl Nexora {
    fn text(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.prefs.english { en } else { zh }
    }
    fn palette(&self) -> Colors {
        Colors::new(self.prefs.light)
    }
    fn save(&mut self) {
        if let Err(err) = self.prefs.save_if_changed(&self.dir, &mut self.saved_prefs) {
            self.error = err.to_string();
            store::log(&self.dir, &self.error)
        }
    }
    fn round_window(&mut self, w: &Window) {
        use windows_sys::Win32::{
            Foundation::{POINT, RECT},
            Graphics::Gdi::*,
        };
        let handle = hwnd(w);
        unsafe {
            if handle.is_null() || IsIconic(handle) != 0 {
                return;
            }
            let scale = w.scale_factor();
            if self.edge_scale != scale {
                if !native::install_frame(handle, scale) {
                    return;
                }
                self.edge_scale = scale;
            }
            if w.is_maximized() {
                if self.region.take().is_some() {
                    SetWindowRgn(handle, null_mut(), 1);
                }
                return;
            }
            let mut frame = RECT::default();
            let mut client = RECT::default();
            let mut origin = POINT::default();
            if GetWindowRect(handle, &mut frame) == 0
                || GetClientRect(handle, &mut client) == 0
                || ClientToScreen(handle, &mut origin) == 0
                || client.right <= 0
                || client.bottom <= 0
            {
                return;
            }
            let x = origin.x - frame.left;
            let y = origin.y - frame.top;
            let bounds = (x, y, client.right, client.bottom);
            if self.region == Some(bounds) {
                return;
            }
            // Clip only the non-client frame. DirectComposition blends the
            // fractional coverage painted by GPUI at all four corners.
            let clip = CreateRectRgn(x, y, x + client.right, y + client.bottom);
            if clip.is_null() {
                return;
            }
            self.region = Some(bounds);
            if SetWindowRgn(handle, clip, 1) == 0 {
                self.region = None;
                DeleteObject(clip);
            }
        }
    }
    fn resize(&mut self, window: &Window) {
        if !self.hidden && !window.is_maximized() && unsafe { IsIconic(hwnd(window)) } == 0 {
            let size = window.viewport_size();
            let (w, h) = (
                f32::from(size.width).round() as u32,
                f32::from(size.height).round() as u32,
            );
            if w >= Preferences::MIN_WIDTH && h >= Preferences::MIN_HEIGHT {
                self.prefs.width = w;
                self.prefs.height = h;
            }
        }
    }
    fn motion(&self, cx: &mut Context<Self>) {
        let run = self.snapshot.is_some() && !self.hidden;
        self.mesh.update(cx, |m, c| m.set_running(run, c));
    }
    fn copy_address(&mut self, target: CopyNotice, address: Ipv4Addr, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(address.to_string()));
        let ok = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .and_then(|text| text.parse::<Ipv4Addr>().ok())
            == Some(address);
        self.show_copy(if ok { target } else { CopyNotice::Failed }, cx);
    }
    fn show_copy(&mut self, notice: CopyNotice, cx: &mut Context<Self>) {
        self.copied = Some(notice);
        self.copy_timer = Some(cx.spawn(async move |weak, c| {
            c.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = weak.update(c, |v, c| {
                v.copied = None;
                c.notify();
            });
        }));
    }
    fn theme(&self, w: &mut Window, cx: &mut Context<Self>) {
        Theme::change(
            if self.prefs.light {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            },
            Some(w),
            cx,
        );
        let p = self.palette();
        let t = Theme::global_mut(cx);
        t.font_family = "Microsoft YaHei UI".into();
        t.colors.background = transparent_black();
        t.colors.foreground = rgb(p.text).into();
        t.colors.border = rgb(p.line).into();
        t.colors.muted_foreground = rgb(p.sub).into();
        t.colors.ring = rgb(p.blue).into();
    }
    fn language(&self, w: &mut Window, cx: &mut Context<Self>) {
        gpui_component::set_locale(if self.prefs.english { "en" } else { "zh-CN" });
        for (input, s) in [
            (&self.address, self.text("IP 或域名", "IP or domain")),
            (&self.nick, self.text("请输入昵称", "Enter nickname")),
            (&self.password, self.text("可选", "Optional")),
            (&self.key, self.text("请输入管理员密钥", "Enter admin key")),
        ] {
            input.update(cx, |i, c| i.set_placeholder(s, w, c));
        }
    }
    fn refresh_server(&mut self, cx: &App) {
        self.server = Credentials::new(&self.dir, &self.address.read(cx).value())
            .ok()
            .map(Arc::new);
        self.remembered = self.server.as_ref().is_some_and(|s| s.admin().remembered());
        self.password_saved = self
            .server
            .as_ref()
            .is_some_and(|s| s.password().remembered());
    }
    fn new(
        dir: PathBuf,
        prefs: Preferences,
        rt: tokio::runtime::Handle,
        check: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let address = cx.new(|c| InputState::new(w, c).default_value(prefs.address.clone()));
        let nick = cx.new(|c| InputState::new(w, c).default_value(prefs.nickname.clone()));
        let password = cx.new(|c| InputState::new(w, c).masked(true));
        let key = cx.new(|c| InputState::new(w, c).masked(true));
        let (tx, rx) = async_channel::bounded(4);
        let tray = if check {
            None
        } else {
            Tray::new(Some(tx))
                .map_err(|e| store::log(&dir, &e.to_string()))
                .ok()
        };
        let mut app = Self {
            cues: cues::Player::new(),
            dialog_focus: cx.focus_handle(),
            remembered: false,
            member: None,
            region: None,
            edge_scale: 0.,
            dir,
            saved_prefs: prefs.clone(),
            prefs,
            rt,
            address,
            nick,
            password,
            password_saved: false,
            server: None,
            key,
            expanded: false,
            settings: false,
            about: false,
            hidden: false,
            session: None,
            snapshot: None,
            error: String::new(),
            copied: None,
            copy_timer: None,
            mesh: cx.new(|_| Mesh::new()),
            tray,
        };
        app.refresh_server(cx);
        app.round_window(w);
        app.theme(w, cx);
        app.language(w, cx);
        cx.subscribe_in(&app.address, w, |app, _, ev, _, c| {
            if matches!(ev, InputEvent::Change) && app.session.is_none() {
                // Only the saved credential is scoped to the server. Keep the
                // editable draft until login succeeds or the user clears it.
                app.refresh_server(c);
                app.error.clear();
                c.notify();
            }
        })
        .detach();
        cx.subscribe_in(&app.key, w, |_, _, ev, _, c| {
            if matches!(ev, InputEvent::Change) {
                c.notify();
            }
        })
        .detach();
        for input in [&app.address, &app.nick, &app.password, &app.key] {
            cx.subscribe_in(input, w, |app, _, ev, w, c| {
                if matches!(ev, InputEvent::PressEnter { .. })
                    && !app.settings
                    && app.session.is_none()
                {
                    app.action(Cmd::Connect, w, c);
                }
            })
            .detach();
        }
        cx.observe_window_bounds(w, |v, w, c| {
            v.round_window(w);
            v.resize(w);
            c.notify();
        })
        .detach();
        cx.observe_window_activation(w, |_, w, c| {
            if w.is_window_active() {
                c.notify();
            }
        })
        .detach();
        let handle = cx.weak_entity();
        w.on_window_should_close(cx, move |w, c| {
            let _ = handle.update(c, |app, c| app.action(Cmd::Close, w, c));
            false
        });
        cx.on_app_quit(|s, _| {
            s.stop();
            s.save();
            s.tray.take();
            async {}
        })
        .detach();
        cx.spawn_in(w, async move |weak, c| {
            while let Ok(cmd) = rx.recv().await {
                if weak
                    .update_in(c, |s, w, c| match cmd {
                        Action::Restore => {
                            s.hidden = false;
                            unsafe {
                                ShowWindow(
                                    hwnd(w),
                                    if IsIconic(hwnd(w)) != 0 {
                                        SW_RESTORE
                                    } else {
                                        SW_SHOW
                                    },
                                );
                            }
                            w.activate_window();
                            s.motion(c);
                            c.notify()
                        }
                        Action::Quit => {
                            s.cues.silence();
                            c.quit();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        app
    }
    fn stop(&self) {
        if let Some(c) = &self.session {
            c.cancel()
        }
    }
    fn connect(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            self.stop();
            return;
        }
        let name = self.nick.read(cx).value().trim().to_owned();
        let Some(server) = self.server.clone() else {
            self.error = self
                .text("请输入有效的服务器地址", "Enter a valid server address")
                .into();
            return;
        };
        if !nexora::protocol::valid_name(&name) {
            self.error = self
                .text(
                    "请填写昵称，最长 64 字节",
                    "Enter a nickname (max 64 bytes)",
                )
                .into();
            return;
        }
        self.error.clear();
        self.copied = None;
        let entered = self.password.read(cx).value().to_string();
        if entered.len() > 256 {
            self.error = self
                .text(
                    "服务器密码最长 256 字节",
                    "Server password exceeds 256 bytes",
                )
                .into();
            return;
        }
        let Ok((password, mut pending_password)) = server.password().resolve(entered) else {
            self.error = self
                .text(
                    "无法读取已保存的服务器密码，请重新输入或忘记密码",
                    "Could not read the saved password. Enter it again or forget it.",
                )
                .into();
            return;
        };
        let typed = self.key.read(cx).value().trim().to_owned();
        let Ok((admin, pending_admin)) = server.admin().resolve(typed) else {
            self.expanded = true;
            self.error = self
                .text(
                    "无法读取已保存的密钥，请重新输入或忘记密钥",
                    "Could not load the saved key. Enter it again or forget it.",
                )
                .into();
            return;
        };
        let opts = Arc::new(client::Options {
            server,
            name,
            password,
            admin,
        });
        // Each update replaces the complete view, including the member list.
        let (tx, rx) = async_channel::bounded(1);
        let cancel = CancellationToken::new();
        self.session = Some(cancel.clone());
        let run = self
            .rt
            .spawn(client::run(self.dir.clone(), opts.clone(), tx, cancel));
        cx.spawn_in(w, async move |weak, c| {
            while let Ok(state) = rx.recv().await {
                if weak
                    .update_in(c, |s, w, c| {
                        if s.snapshot.is_none() {
                            if state.admin && pending_admin {
                                if opts.server.admin().remember(&opts.admin).is_ok() {
                                    s.remembered = true;
                                } else {
                                    s.show_copy(CopyNotice::SaveFailed, c);
                                }
                            }
                            if pending_password {
                                pending_password = false;
                                if opts.server.password().remember(&opts.password).is_ok() {
                                    s.password_saved = true;
                                } else {
                                    s.show_copy(CopyNotice::PasswordSaveFailed, c);
                                }
                            }
                            s.password.update(c, |v, c| v.set_value("", w, c));
                            s.prefs.address = s.address.read(c).value().trim().to_owned();
                            s.prefs.nickname.clone_from(&opts.name);
                            s.save();
                            s.key.update(c, |v, c| v.set_value("", w, c));
                            s.expanded = false;
                        }
                        if state.reconnecting || !state.admin {
                            s.member = None;
                        } else if let Some(dialog) = &mut s.member {
                            dialog.refresh(&state);
                        }
                        s.cues.update(s.snapshot.as_ref(), Some(&state));
                        if s.snapshot.replace(state).is_none() {
                            s.motion(c);
                        }
                        if !s.hidden {
                            c.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = run.await;
            let _ = weak.update_in(c, |s, w, c| {
                s.session = None;
                s.cues.update(s.snapshot.as_ref(), None);
                s.snapshot = None;
                s.copied = None;
                s.member = None;
                s.motion(c);
                s.error = match result {
                    Ok(Ok(())) => String::new(),
                    Ok(Err(err)) => err.to_string(),
                    Err(_) => s.text("网络任务停止", "Network task stopped").into(),
                };
                if s.error.contains("服务器密码错误") {
                    if !pending_password && opts.server.password().forget().is_ok() {
                        s.password_saved = false;
                    }
                    s.password.update(c, |v, c| {
                        v.set_value("", w, c);
                        v.focus(w, c);
                    });
                    if s.prefs.english {
                        s.error = if s.error.contains("无需密码") {
                            "This server does not require a password.".into()
                        } else if s.error.contains("次数过多") {
                            "Too many incorrect passwords. Try again in 10 minutes.".into()
                        } else {
                            "Incorrect server password. Try again.".into()
                        };
                    }
                }
                if !s.error.is_empty() {
                    store::log(&s.dir, &s.error)
                }
                c.notify();
            });
        })
        .detach();
    }
    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self
            .snapshot
            .as_ref()
            .filter(|s| s.admin && !s.reconnecting)
            .cloned()
        else {
            return;
        };
        let Some(d) = self.member.as_mut().filter(|d| !d.busy) else {
            return;
        };
        let Some(action) = d.confirm else {
            return;
        };
        let command = Command {
            action,
            ip: d.ip,
            session: d.details.session,
        };
        d.busy = true;
        cx.spawn(async move |weak, c| {
            let result = s.moderate(command).await;
            let _ = weak.update(c, |v, c| {
                if let Some(dialog) = &mut v.member
                    && dialog.busy
                    && dialog.details.session == command.session
                {
                    dialog.busy = false;
                    dialog.confirm = None;
                    dialog.message = result.err().unwrap_or_else(|| {
                        match (action, v.prefs.english) {
                            (Moderation::Kick, false) => "已踢出用户",
                            (Moderation::Ban, false) => "已封禁设备",
                            (Moderation::Kick, true) => "User kicked",
                            (Moderation::Ban, true) => "Device banned",
                        }
                        .into()
                    });
                    c.notify();
                }
            });
        })
        .detach();
    }
    fn action(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        match cmd {
            Cmd::Inspect(ip) => {
                if self.member.is_some() || self.settings {
                    return;
                }
                if let Some(s) = self
                    .snapshot
                    .as_ref()
                    .filter(|s| s.admin && !s.reconnecting)
                    && let Some(peer) = s.peers.by_ip(ip)
                    && let Some(details) = peer.details
                {
                    self.member = Some(MemberDialog {
                        virtual_ip: s.subnet.address(ip),
                        ip,
                        name: peer.name.clone().into(),
                        details,
                        confirm: None,
                        busy: false,
                        message: String::new(),
                    });
                    self.dialog_focus.focus(w);
                }
            }
            Cmd::CopySource => {
                if let Some(d) = &self.member {
                    self.copy_address(CopyNotice::Source, d.details.source, cx);
                }
            }
            Cmd::Confirm(action) => {
                if let Some(d) = &mut self.member {
                    d.confirm = Some(action);
                }
            }
            Cmd::Submit => self.submit(cx),
            Cmd::Back => {
                if let Some(d) = &mut self.member {
                    d.confirm = None;
                }
            }
            Cmd::CloseMember => {
                self.member = None;
                self.copied = None;
            }
            Cmd::Minimize => w.minimize_window(),
            Cmd::Maximize => w.zoom_window(),
            Cmd::Close => {
                self.resize(w);
                if self.prefs.close_to_tray && self.tray.is_some() {
                    self.save();
                    self.hidden = true;
                    self.motion(cx);
                    self.copied = None;
                    unsafe {
                        ShowWindow(hwnd(w), SW_HIDE);
                    }
                } else {
                    cx.quit();
                    return;
                }
            }
            Cmd::Settings => {
                self.settings = true;
                self.about = false;
                self.dialog_focus.focus(w);
            }
            Cmd::General => self.about = false,
            Cmd::About => self.about = true,
            Cmd::Dismiss => self.settings = false,
            Cmd::Light(b) if self.prefs.light == b => return,
            Cmd::Light(b) => {
                self.prefs.light = b;
                self.theme(w, cx);
                self.save()
            }
            Cmd::English(b) if self.prefs.english == b => return,
            Cmd::English(b) => {
                self.prefs.english = b;
                self.language(w, cx);
                self.save()
            }
            Cmd::ToTray => {
                self.prefs.close_to_tray = !self.prefs.close_to_tray;
                self.save()
            }
            Cmd::ForgetKey | Cmd::ForgetPassword => {
                if self.session.is_some() {
                    return;
                }
                let Some(server) = &self.server else { return };
                let password = matches!(cmd, Cmd::ForgetPassword);
                let credential = if password {
                    server.password()
                } else {
                    server.admin()
                };
                let result = credential.forget();
                if result.is_ok() {
                    let (input, remembered) = if password {
                        (&self.password, &mut self.password_saved)
                    } else {
                        (&self.key, &mut self.remembered)
                    };
                    input.update(cx, |input, c| input.set_value("", w, c));
                    *remembered = false;
                    self.error.clear();
                } else {
                    self.error = self
                        .text(
                            "清除凭据失败，请检查文件权限",
                            "Could not remove the saved credential",
                        )
                        .into();
                }
            }
            Cmd::Admin => {
                self.expanded = !self.expanded;
                if self.expanded {
                    self.key.update(cx, |k, c| k.focus(w, c));
                } else {
                    w.blur();
                }
            }
            Cmd::Connect => self.connect(w, cx),
            Cmd::Copy(ip) => {
                if let Some(s) = &self.snapshot {
                    let address = s.subnet.address(ip);
                    self.copy_address(CopyNotice::Virtual(address), address, cx);
                }
            }
        }
        cx.notify()
    }
}
impl Drop for Nexora {
    fn drop(&mut self) {
        self.stop();
    }
}
fn run(check: bool) -> Result<()> {
    let dir = store::base()?;
    let _lock = store::lock(&dir)?;
    let prefs: Preferences = store::config(&dir)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let handle = rt.handle().clone();
    if check {
        nexora::adapter::check_library(&dir).inspect_err(|e| store::log(&dir, &e.to_string()))?;
        store::log(&dir, "Wintun library check complete");
    }
    let check_result = std::rc::Rc::new(std::cell::Cell::new(!check));
    let completed = check_result.clone();
    let logs = dir.clone();
    Application::new().with_assets(art::Assets).run(move |cx| {
        gpui_component::init(cx);
        let bounds = Bounds::centered(
            None,
            size(
                px(prefs.width.clamp(Preferences::MIN_WIDTH, 3840) as f32),
                px(prefs.height.clamp(Preferences::MIN_HEIGHT, 2160) as f32),
            ),
            cx,
        );
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_background: WindowBackgroundAppearance::Transparent,
            window_min_size: Some(size(
                px(Preferences::MIN_WIDTH as f32),
                px(Preferences::MIN_HEIGHT as f32),
            )),
            titlebar: Some(TitlebarOptions {
                title: Some("Nexora".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            show: !check,
            focus: !check,
            ..Default::default()
        };
        let result = cx.open_window(opts, move |w, c| {
            unsafe {
                let h = hwnd(w);
                let corner = DWMWCP_ROUND;
                DwmSetWindowAttribute(
                    h,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    (&corner as *const i32).cast(),
                    4,
                );
                let ico = LoadIconW(
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::without_provenance::<u16>(1),
                );
                SendMessageW(h, WM_SETICON, ICON_BIG as usize, ico as isize);
                SendMessageW(h, WM_SETICON, ICON_SMALL as usize, ico as isize);
            }
            let v = c.new(|c| Nexora::new(dir, prefs, handle, check, w, c));
            c.new(|c| Root::new(v, w, c))
        });
        if let Err(e) = result {
            store::log(&logs, &e.to_string());
            if !check {
                warn(&e.to_string())
            }
            cx.quit();
            return;
        }
        if check {
            cx.spawn(async move |c| {
                c.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let _ = c.update(|c| {
                    store::log(&logs, "UI check complete");
                    completed.set(true);
                    c.quit();
                });
            })
            .detach();
        }
    });
    rt.shutdown_timeout(Duration::from_secs(2));
    anyhow::ensure!(check_result.get(), "UI 自检未完成");
    Ok(())
}
fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--wintun")
    {
        let _ = nexora::adapter_worker::run_worker();
        return;
    }
    let check = std::env::args().any(|v| v == "--check");
    if let Err(e) = run(check).context("Nexora 启动失败") {
        if !check {
            warn(&format!("{e:#}"))
        }
        std::process::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{Details, MemberDialog, Moderation, Peer, Snapshot};
    #[test]
    fn dialog_tracks_source_but_does_not_follow_a_reused_ip() {
        let mut state = Snapshot::default();
        let details = Details {
            source: [192, 0, 2, 1].into(),
            session: [1; 16],
        };
        let mut dialog = MemberDialog {
            ip: 2,
            virtual_ip: [10, 1, 0, 2].into(),
            name: "guest".into(),
            details,
            confirm: Some(Moderation::Kick),
            busy: false,
            message: String::new(),
        };
        let updated = Details {
            source: [192, 0, 2, 2].into(),
            ..details
        };
        let members = |details| {
            [Peer {
                ip: 2,
                name: "guest".into(),
                ms: Some(22),
                loss_tenths: None,
                details: Some(details),
            }]
            .into_iter()
            .collect()
        };
        state.peers = members(updated);
        dialog.refresh(&state);
        assert_eq!(dialog.details, updated);
        assert!(dialog.confirm.is_some());
        state.peers = members(Details {
            session: [2; 16],
            ..details
        });
        dialog.refresh(&state);
        assert_eq!(dialog.details, updated);
        assert!(dialog.confirm.is_none());
        assert!(!dialog.message.is_empty());
    }
}

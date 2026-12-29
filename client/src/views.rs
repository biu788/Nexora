use super::*;
use crate::button_content::{AlignedLabel, ButtonContent};
use gpui::prelude::FluentBuilder;

fn rate(n: u64) -> String {
    if n >= 1048576 {
        format!("{:.1} MB/s", n as f64 / 1048576.)
    } else {
        format!("{:.1} KB/s", n as f64 / 1024.)
    }
}
fn column(width: f32) -> Div {
    row()
        .w(px(width))
        .flex_shrink_0()
        .justify_center()
        .gap(px(6.))
}
#[derive(Clone, Copy)]
struct MemberColumns {
    long_ips: bool,
    delay: f32,
    loss: f32,
}
impl MemberColumns {
    fn new(s: &Snapshot) -> Self {
        let long_ips = s.subnet.address(s.subnet.capacity()).to_string().len() > 11;
        let (delay, loss) = if long_ips { (78., 54.) } else { (84., 60.) };
        Self {
            long_ips,
            delay,
            loss,
        }
    }
    fn ip(self) -> Div {
        column(if self.long_ips { 146. } else { 132. }).when(self.long_ips, |d| d.pr(px(15.)))
    }
}
fn dialog_panel(width: f32, p: Colors) -> Div {
    col()
        .w(px(width))
        .rounded(px(12.))
        .bg(rgb(p.panel))
        .border_1()
        .border_color(rgb(p.line))
        .shadow_lg()
        .occlude()
}
fn dialog_overlay(panel: Div) -> Div {
    row()
        .absolute()
        .inset_0()
        .justify_center()
        .occlude()
        .bg(rgba(0x030710a0))
        .child(panel)
}
fn color_chip(active: bool) -> Style {
    if active {
        Style::Selected
    } else {
        Style::Plain
    }
}
impl Nexora {
    fn btn(
        &self,
        id: impl Into<ElementId>,
        style: Style,
        glyph: &'static str,
        title: &'static str,
        cmd: Cmd,
        c: &Context<Self>,
    ) -> Stateful<Div> {
        button(id, style, self.palette(), glyph, title).on_click(c.listener(move |v, _, w, c| {
            c.stop_propagation();
            v.action(cmd, w, c)
        }))
    }
    fn title(&self, w: &Window, c: &Context<Self>) -> Div {
        let p = self.palette();
        let max = w.is_maximized();
        let r = px(if max { 0. } else { controls::CORNER });
        row()
            .h(px(38.))
            .w_full()
            .flex_shrink_0()
            .bg(rgb(p.head))
            .rounded_tl(r)
            .rounded_tr(r)
            .pr(px(6.))
            .gap(px(2.))
            .on_children_prepainted(|bounds, w, _| {
                // Only the first child (logo, title and free space) is draggable.
                native::set_caption(bounds[0], w);
            })
            .child(
                row()
                    .h_full()
                    .flex_1()
                    .pl(px(10.))
                    .gap(px(7.))
                    .child(
                        img(ImageSource::Resource(Resource::Embedded("logo.svg".into())))
                            .size(px(23.)),
                    )
                    .child(
                        label("Nexora")
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD),
                    ),
            )
            .child(
                self.btn(
                    "theme",
                    Style::Caption,
                    if self.prefs.light { "moon" } else { "sun" },
                    "",
                    Cmd::Light(!self.prefs.light),
                    c,
                )
                .when(!self.prefs.light, |d| d.text_color(rgb(p.warn))),
            )
            .child(div().h(px(16.)).w(px(1.)).bg(rgb(p.line)))
            .child(self.btn("min", Style::Caption, "min", "", Cmd::Minimize, c))
            .child(self.btn(
                "max",
                Style::Caption,
                if max { "restore" } else { "max" },
                "",
                Cmd::Maximize,
                c,
            ))
            .child(self.btn("close", Style::Close, "close", "", Cmd::Close, c))
    }
    fn toolbar(&self, c: &Context<Self>) -> Div {
        let p = self.palette();
        let active = self.snapshot.as_ref().is_some_and(|s| !s.reconnecting);
        let text = if active {
            self.text("断开", "Disconnect")
        } else if self.session.is_some() {
            self.text("取消连接", "Cancel")
        } else {
            self.text("连接", "Connect")
        };
        row()
            .bg(rgb(p.head))
            .w_full()
            .flex_shrink_0()
            .h(px(50.))
            .px(px(11.))
            .pb(px(5.))
            .gap(px(8.))
            .border_b_1()
            .border_color(rgb(p.line))
            .child(
                self.btn(
                    "toggle",
                    if active {
                        Style::Disconnect
                    } else {
                        Style::Secondary
                    },
                    if active { "leave" } else { "server" },
                    text,
                    Cmd::Connect,
                    c,
                )
                .flex_1(),
            )
            .child(
                self.btn(
                    "settings",
                    Style::Secondary,
                    "gear",
                    self.text("设置", "Settings"),
                    Cmd::Settings,
                    c,
                )
                .flex_1(),
            )
    }
    fn field(&self, title: &'static str, input: &Entity<InputState>, symbol: &'static str) -> Div {
        let p = self.palette();
        let mut field = Input::new(input)
            .disabled(self.session.is_some())
            .h(px(39.))
            .rounded(px(6.))
            .text_size(px(14.));
        if !symbol.is_empty() {
            field = field.prefix(icon(symbol, 17.).text_color(rgb(p.sub)));
        }
        col()
            .w_full()
            .gap(px(5.))
            .child(label(title).text_color(rgb(p.muted)).text_size(px(13.)))
            .child(field)
    }
    fn login(&self, c: &Context<Self>) -> Stateful<Div> {
        let p = self.palette();
        let expanded = self.expanded;
        let h = 97.;
        let key_set = !self.key.read(c).value().trim().is_empty();
        let busy = self.session.is_some();
        col()
            .flex_1()
            .w_full()
            .bg(rgb(p.bg))
            .id("login-content")
            .min_h_0()
            .overflow_y_scroll()
            .items_center()
            .child(
                row()
                    .relative()
                    .justify_center()
                    .h(px(h))
                    .flex_shrink_0()
                    .w_full()
                    .mt(px(6.))
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .w_full()
                            .h(px(128.))
                            .left_0()
                            .top(px((h - 128.) / 2.))
                            .child(
                                img(ImageSource::Resource(Resource::Embedded("wave.svg".into())))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        img(ImageSource::Resource(Resource::Embedded("logo.svg".into())))
                            .size(px(52.)),
                    ),
            )
            .child(
                label(self.text("连接到服务器", "Connect to server"))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(21.))
                    .h(px(30.))
                    .flex_shrink_0()
                    .line_height(px(30.)),
            )
            .child(
                col()
                    .w_full()
                    .max_w(px(470.))
                    .px(px(22.))
                    .mt(px(12.))
                    .flex_shrink_0()
                    .gap(px(8.))
                    .child(self.field(self.text("服务器地址", "Server address"), &self.address, ""))
                    .child(
                        row()
                            .w_full()
                            .gap(px(12.))
                            .child(div().flex_1().min_w_0().child(self.field(
                                self.text("昵称", "Nickname"),
                                &self.nick,
                                "",
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .relative()
                                    .child(self.field(
                                        if self.password_saved {
                                            self.text("服务器密码（已保存）", "Password (saved)")
                                        } else {
                                            self.text("服务器密码", "Server password")
                                        },
                                        &self.password,
                                        "",
                                    ))
                                    .when(self.password_saved && !busy, |d| {
                                        d.child(
                                            self.btn(
                                                "forget-password",
                                                Style::Plain,
                                                "",
                                                self.text("忘记", "Forget"),
                                                Cmd::ForgetPassword,
                                                c,
                                            )
                                            .absolute()
                                            .right_0()
                                            .top(px(-2.))
                                            .h(px(22.))
                                            .px(px(4.))
                                            .text_color(rgb(p.blue)),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(9.))
                            .child(
                                self.btn(
                                    "advanced",
                                    Style::Plain,
                                    if expanded { "collapse" } else { "expand" },
                                    self.text("管理员连接", "Admin connection"),
                                    Cmd::Admin,
                                    c,
                                )
                                .text_color(rgb(p.blue))
                                .px(px(3.)),
                            )
                            .when(key_set || self.remembered, |d| {
                                d.child(
                                    label(if key_set {
                                        self.text("已填写密钥", "Key entered")
                                    } else {
                                        self.text("已记住密钥", "Key saved")
                                    })
                                    .text_size(px(12.))
                                    .text_color(rgb(p.good)),
                                )
                            })
                            .when(self.remembered && !busy, |d| {
                                d.child(div().flex_1()).child(
                                    self.btn(
                                        "forget-key",
                                        Style::Plain,
                                        "",
                                        self.text("忘记密钥", "Forget key"),
                                        Cmd::ForgetKey,
                                        c,
                                    )
                                    .h(px(26.))
                                    .px(px(7.))
                                    .text_color(rgb(p.muted)),
                                )
                            }),
                    )
                    .when(expanded, |d| {
                        d.child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .child(
                                    self.field(
                                        self.text("管理员密钥", "Admin key"),
                                        &self.key,
                                        "key",
                                    )
                                    .flex_shrink_0(),
                                )
                                .with_animation(
                                    "admin-expand",
                                    Animation::new(Duration::from_millis(145)),
                                    |d, t| d.h(px(64. * (1. - (1. - t).powi(3)))),
                                ),
                        )
                    })
                    .child(
                        self.btn(
                            "login",
                            Style::Primary,
                            if busy { "close" } else { "go" },
                            if busy {
                                self.text("取消连接", "Cancel")
                            } else {
                                self.text("连接", "Connect")
                            },
                            Cmd::Connect,
                            c,
                        )
                        .w_full(),
                    )
                    .when(!self.error.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(rgb(p.bad))
                                .child(self.error.clone()),
                        )
                    }),
            )
    }
    fn usage(&self, s: &Snapshot) -> Div {
        let p = self.palette();
        let total = s.sent + s.received;
        let (amount, unit) = if total >= 1073741824 {
            (total as f64 / 1073741824., "GB")
        } else {
            (total as f64 / 1048576., "MB")
        };
        row()
            .w_full()
            .h(px(112.))
            .flex_shrink_0()
            .pl(px(18.))
            .pr(px(7.))
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.line))
            .child(
                col()
                    .flex_1()
                    .gap(px(5.))
                    .child(
                        row()
                            .gap(px(6.))
                            .text_color(rgb(p.muted))
                            .child(icon("traffic", 16.).text_color(rgb(p.muted)))
                            .child(
                                self.text("本机流量 · 本次连接", "Local traffic · This session"),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                label(format!("{amount:.2}"))
                                    .text_size(px(25.))
                                    .h(px(31.))
                                    .line_height(px(31.))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                label(unit)
                                    .mt(px(6.))
                                    .text_color(rgb(p.muted))
                                    .text_size(px(14.)),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(9.))
                            .text_size(px(12.))
                            .text_color(rgb(p.muted))
                            .child(
                                row()
                                    .gap(px(2.))
                                    .child(icon("up", 14.).text_color(rgb(p.blue)))
                                    .child(label(format!(
                                        "{} {}",
                                        self.text("上传", "Up"),
                                        rate(s.up)
                                    ))),
                            )
                            .child(
                                row()
                                    .gap(px(2.))
                                    .child(icon("down", 14.).text_color(rgb(p.good)))
                                    .child(label(format!(
                                        "{} {}",
                                        self.text("下载", "Down"),
                                        rate(s.down)
                                    ))),
                            ),
                    ),
            )
            .child(self.mesh.clone())
    }
    fn columns() -> Div {
        row().w_full().px(px(3.))
    }
    fn member_row(
        &self,
        s: &Snapshot,
        peer: &Peer,
        columns: MemberColumns,
        c: &Context<Self>,
    ) -> Div {
        let p = self.palette();
        let ip = peer.ip;
        let group = SharedString::from(format!("peer-{ip}"));
        let (ms, loss) = if s.reconnecting {
            (None, None)
        } else {
            (peer.ms, peer.loss_tenths)
        };
        let (delay, drop_color, bars) = quality(ms, loss, p);
        let can_inspect = s.admin && !s.reconnecting && peer.details.is_some();
        let address = s.subnet.address(ip);
        let copied = self.copied == Some(CopyNotice::Virtual(address));
        let copy = self
            .btn(
                ("copy", ip as usize),
                Style::Copy,
                if copied { "check" } else { "copy" },
                "",
                Cmd::Copy(ip),
                c,
            )
            .when(!copied, |b| {
                b.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.))
            });
        Self::columns()
            .group(group.clone())
            .relative()
            .h(px(44.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(p.line))
            .child(
                // Keep the full row interactive, including the gaps around the highlight.
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(2.))
                    .bottom(px(2.))
                    .rounded(px(5.))
                    .group_hover(group.clone(), |d| d.bg(rgb(p.hover))),
            )
            .child(
                row()
                    .min_w_0()
                    .flex_1()
                    .h(px(24.))
                    // Keep the name centered under its header. The action
                    // uses the gutter before the IP, even on the longest row.
                    .when(can_inspect, |d| {
                        d.relative().left(px((controls::INFO_WIDTH + 3.) / 2.))
                    })
                    .justify_center()
                    .gap(px(3.))
                    .text_color(rgb(p.text))
                    .child(
                        row()
                            .h_full()
                            .overflow_hidden()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .child(
                                AlignedLabel::new(peer.name.clone(), 13.5)
                                    .with_tooltip(("peer-name", ip as usize)),
                            ),
                    )
                    .when(ip == s.ip, |d| {
                        d.child(
                            row()
                                .h_full()
                                .flex_shrink_0()
                                .text_color(rgb(p.blue))
                                .child(AlignedLabel::new(self.text("我", "Me"), 12.)),
                        )
                    })
                    .when(can_inspect, |d| {
                        d.child(
                            self.btn(
                                ("info", ip as usize),
                                Style::Info,
                                "info",
                                "",
                                Cmd::Inspect(ip),
                                c,
                            )
                            .opacity(0.)
                            .group_hover(group, |s| s.opacity(1.)),
                        )
                    }),
            )
            .child(
                columns
                    .ip()
                    .relative()
                    .h_full()
                    .child(
                        label(address.to_string())
                            .when(columns.long_ips, |d| d.text_size(px(12.5))),
                    )
                    .child(
                        div()
                            .absolute()
                            .right(px(if columns.long_ips { -2. } else { 2. }))
                            .top_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(copy),
                    ),
            )
            .child(
                column(columns.delay)
                    .text_color(rgb(delay))
                    .when(!bars.is_empty(), |d| {
                        d.child(icon(bars, 15.).text_color(rgb(delay)))
                    })
                    .child(label(ms.map_or_else(|| "—".into(), |n| format!("{n} ms")))),
            )
            .child(
                column(columns.loss)
                    .text_color(rgb(drop_color))
                    .child(label(loss.map_or_else(
                        || "—".into(),
                        |n| format!("{:.1}%", n as f32 / 10.),
                    ))),
            )
    }
    fn online(&self, s: &Snapshot, c: &Context<Self>) -> Div {
        let p = self.palette();
        let columns = MemberColumns::new(s);
        let head = Self::columns()
            .h(px(39.))
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(rgb(p.sub))
            .child(
                row()
                    .flex_1()
                    .justify_center()
                    .child(self.text("用户", "User")),
            )
            .child(columns.ip().child(self.text("虚拟 IP", "Virtual IP")))
            .child(column(columns.delay).child(self.text("延迟", "Latency")))
            .child(column(columns.loss).child(self.text("丢包", "Loss")));
        let list = uniform_list(
            "peers",
            s.peers.len(),
            c.processor(move |app, range: std::ops::Range<usize>, _, c| {
                let Some(s) = &app.snapshot else {
                    return Vec::new();
                };
                range
                    .filter_map(|i| s.peers.get(i))
                    .map(|peer| app.member_row(s, peer, columns, c))
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0()
        .w_full();
        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(rgb(p.panel))
            .child(self.usage(s))
            .child(
                col()
                    .flex_1()
                    .min_h_0()
                    .px(px(10.))
                    .text_color(rgb(p.muted))
                    .text_size(px(13.5))
                    .child(head)
                    .child(list),
            )
    }
    fn copy_notice(&self, notice: CopyNotice) -> Div {
        let p = self.palette();
        let (glyph, color, text) = match notice {
            CopyNotice::Virtual(ip) => (
                "check",
                p.good,
                format!("{} {ip}", self.text("已复制", "Copied")),
            ),
            CopyNotice::Source => (
                "check",
                p.good,
                self.text("已复制真实 IP", "Real IP copied").to_string(),
            ),
            CopyNotice::PasswordSaveFailed => (
                "close",
                p.bad,
                self.text("服务器密码未能保存", "Could not save password")
                    .to_owned(),
            ),
            CopyNotice::SaveFailed => (
                "close",
                p.bad,
                self.text("管理员密钥未能保存", "Could not save admin key")
                    .to_owned(),
            ),
            CopyNotice::Failed => (
                "close",
                p.bad,
                self.text("复制失败，请重试", "Copy failed. Try again.")
                    .to_string(),
            ),
        };
        row()
            .absolute()
            .bottom(px(49.))
            .left_0()
            .right_0()
            .justify_center()
            .child(
                row()
                    .gap(px(7.))
                    .h(px(34.))
                    .px(px(13.))
                    .rounded(px(9.))
                    .bg(rgb(p.head))
                    .border_1()
                    .border_color(rgb(p.line))
                    .shadow_md()
                    .text_color(rgb(p.text))
                    .child(ButtonContent::inline(glyph, color, 16., text, 13.)),
            )
    }
    fn footer(&self, radius: Pixels) -> Div {
        let p = self.palette();
        let (color, status) = match &self.snapshot {
            Some(s) if s.reconnecting => (p.warn, self.text("重连中…", "Reconnecting…")),
            Some(_) => (p.good, self.text("已连接", "Connected")),
            None if self.session.is_some() => (p.warn, self.text("连接中…", "Connecting…")),
            None => (p.sub, self.text("未连接", "Disconnected")),
        };
        row()
            .h(px(35.))
            .w_full()
            .flex_shrink_0()
            .px(px(12.))
            .text_size(px(12.5))
            .text_color(rgb(p.muted))
            .bg(rgb(p.head))
            .border_t_1()
            .border_color(rgb(p.line))
            .rounded_bl(radius)
            .rounded_br(radius)
            .when_some(self.snapshot.as_ref(), |d, s| {
                let message = format!("{} {}", s.peers.len(), self.text("人在线", "online"));
                d.child(
                    row()
                        .h_full()
                        .child(ButtonContent::inline("people", p.muted, 16., message, 13.)),
                )
            })
            .child(div().flex_1())
            .child(
                row()
                    .h_full()
                    .text_color(rgb(color))
                    .child(ButtonContent::inline("status", color, 8., status, 13.)),
            )
    }
    fn member_dialog(&self, d: &MemberDialog, c: &Context<Self>) -> Div {
        let p = self.palette();
        let can_act = self.snapshot.as_ref().is_some_and(|s| s.ip != d.ip);
        let ip = d.details.source.to_string();
        let mut panel = dialog_panel(332., p).child(
            row()
                .h(px(46.))
                .pl(px(17.))
                .pr(px(9.))
                .justify_between()
                .border_b_1()
                .border_color(rgb(p.line))
                .child(
                    label(self.text("用户信息", "User details"))
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    self.btn(
                        "close-member",
                        Style::Plain,
                        "close",
                        "",
                        Cmd::CloseMember,
                        c,
                    )
                    .w(px(30.)),
                ),
        );
        let data = |caption: &'static str| {
            row().w_full().h(px(29.)).gap(px(8.)).child(
                label(caption)
                    .w(px(78.))
                    .flex_shrink_0()
                    .text_color(rgb(p.sub)),
            )
        };
        panel = panel.child(
            col()
                .px(px(17.))
                .py(px(12.))
                .gap(px(3.))
                .child(
                    data(self.text("用户", "User")).child(
                        row()
                            .h_full()
                            .min_w_0()
                            .overflow_hidden()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                AlignedLabel::new(d.name.clone(), 13.).with_tooltip("member-name"),
                            ),
                    ),
                )
                .child(
                    data(self.text("虚拟 IP", "Virtual IP"))
                        .child(label(d.virtual_ip.to_string()))
                        .child(div().flex_1())
                        .child(self.btn(
                            "virtual-copy",
                            Style::Copy,
                            if self.copied == Some(CopyNotice::Virtual(d.virtual_ip)) {
                                "check"
                            } else {
                                "copy"
                            },
                            "",
                            Cmd::Copy(d.ip),
                            c,
                        )),
                )
                .child(
                    data(self.text("真实 IP", "Real IP"))
                        .child(label(ip))
                        .child(div().flex_1())
                        .child(self.btn(
                            "source-copy",
                            Style::Copy,
                            if self.copied == Some(CopyNotice::Source) {
                                "check"
                            } else {
                                "copy"
                            },
                            "",
                            Cmd::CopySource,
                            c,
                        )),
                ),
        );
        if !d.message.is_empty() || d.busy {
            panel = panel.child(div().px(px(17.)).pb(px(16.)).text_color(rgb(p.blue)).child(
                if d.busy {
                    self.text("处理中…", "Working…").to_owned()
                } else {
                    d.message.clone()
                },
            ));
        } else if can_act {
            let mut actions = row().gap(px(9.)).px(px(16.)).pb(px(16.));
            if let Some(action) = d.confirm {
                let ban = action == Moderation::Ban;
                let prompt = if ban {
                    self.text("封禁这台设备？它将立即断开，且无法再次使用当前设备凭据加入。","Ban this device and prevent it from rejoining with its current credentials?")
                } else {
                    self.text(
                        "踢出该用户？对方可以手动重新加入。",
                        "Kick this user? They can rejoin manually.",
                    )
                };
                panel = panel.child(
                    div()
                        .px(px(17.))
                        .pb(px(14.))
                        .text_color(rgb(p.muted))
                        .child(prompt),
                );
                actions = actions
                    .child(
                        self.btn(
                            "back",
                            Style::Secondary,
                            "",
                            self.text("取消", "Cancel"),
                            Cmd::Back,
                            c,
                        )
                        .flex_1(),
                    )
                    .child(
                        self.btn(
                            "submit",
                            Style::Disconnect,
                            "",
                            if ban {
                                self.text("确认封禁", "Confirm ban")
                            } else {
                                self.text("确认踢出", "Confirm kick")
                            },
                            Cmd::Submit,
                            c,
                        )
                        .flex_1(),
                    );
            } else {
                actions = actions
                    .child(
                        self.btn(
                            "kick",
                            Style::Secondary,
                            "leave",
                            self.text("踢出", "Kick"),
                            Cmd::Confirm(Moderation::Kick),
                            c,
                        )
                        .flex_1(),
                    )
                    .child(
                        self.btn(
                            "ban",
                            Style::Disconnect,
                            "ban",
                            self.text("封禁", "Ban"),
                            Cmd::Confirm(Moderation::Ban),
                            c,
                        )
                        .flex_1(),
                    );
            }
            panel = panel.child(actions);
        }
        dialog_overlay(panel)
    }
    fn dialog(&self, c: &Context<Self>) -> Div {
        let p = self.palette();
        let a = self.about;
        let mut content = col().flex_1().px(px(15.)).gap(px(10.));
        if a {
            content = content.child(
                row()
                    .h(px(60.))
                    .gap(px(9.))
                    .child(
                        img(ImageSource::Resource(Resource::Embedded("logo.svg".into())))
                            .size(px(44.)),
                    )
                    .child(
                        row()
                            .h(px(32.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(AlignedLabel::new("Nexora", 20.)),
                    )
                    .child(
                        row()
                            .h(px(26.))
                            .px(px(9.))
                            .rounded(px(6.))
                            .bg(rgba((p.blue << 8) | 28))
                            .text_color(rgb(p.blue))
                            .child(AlignedLabel::new(format!("v{}", nexora::VERSION), 14.)),
                    ),
            );
            for (key, val) in [
                (self.text("作者", "Author"), SharedString::from("biu788")),
                (
                    self.text("通信协议", "Protocol"),
                    format!("Nexora v{}", nexora::protocol::PROTOCOL_VERSION).into(),
                ),
                (self.text("传输加密", "Encryption"), "QUIC · TLS 1.3".into()),
                (self.text("虚拟网卡", "Adapter"), "Wintun".into()),
                (self.text("技术栈", "Built with"), "Rust · GPUI".into()),
            ] {
                content = content.child(
                    row()
                        .justify_between()
                        .child(label(key).text_color(rgb(p.sub)))
                        .child(label(val)),
                );
            }
        } else {
            content = content
                .child(label(self.text("语言", "Language")).text_color(rgb(p.sub)))
                .child(
                    row()
                        .gap(px(5.))
                        .child(
                            self.btn(
                                "zh",
                                color_chip(!self.prefs.english),
                                "",
                                "简体中文",
                                Cmd::English(false),
                                c,
                            )
                            .flex_1(),
                        )
                        .child(
                            self.btn(
                                "en",
                                color_chip(self.prefs.english),
                                "",
                                "English",
                                Cmd::English(true),
                                c,
                            )
                            .flex_1(),
                        ),
                )
                .child(label(self.text("外观", "Appearance")).text_color(rgb(p.sub)))
                .child(
                    row()
                        .gap(px(5.))
                        .child(
                            self.btn(
                                "dark",
                                color_chip(!self.prefs.light),
                                "moon",
                                self.text("深色", "Dark"),
                                Cmd::Light(false),
                                c,
                            )
                            .flex_1(),
                        )
                        .child(
                            self.btn(
                                "light",
                                color_chip(self.prefs.light),
                                "sun",
                                self.text("浅色", "Light"),
                                Cmd::Light(true),
                                c,
                            )
                            .flex_1(),
                        ),
                )
                .child(
                    row()
                        .justify_between()
                        .mt(px(9.))
                        .child(label(self.text("关闭到托盘", "Close to tray")))
                        .child(self.btn(
                            "tray",
                            Style::Toggle(self.prefs.close_to_tray),
                            "",
                            "",
                            Cmd::ToTray,
                            c,
                        )),
                );
        }
        let dialog = dialog_panel(372., p)
            .child(
                row()
                    .h(px(48.))
                    .px(px(10.))
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .child(
                        label(self.text("设置", "Settings"))
                            .ml(px(5.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.)),
                    )
                    .child(
                        self.btn("dismiss", Style::Plain, "close", "", Cmd::Dismiss, c)
                            .w(px(32.)),
                    ),
            )
            .child(
                row()
                    .items_start()
                    .py(px(15.))
                    .h(px(258.))
                    .child(
                        col()
                            .w(px(86.))
                            .h_full()
                            .px(px(7.))
                            .gap(px(6.))
                            .border_r_1()
                            .border_color(rgb(p.line))
                            .child(
                                self.btn(
                                    "general",
                                    Style::Tab(!a),
                                    "gear",
                                    self.text("通用", "General"),
                                    Cmd::General,
                                    c,
                                )
                                .h(px(54.))
                                .flex_col(),
                            )
                            .child(
                                self.btn(
                                    "about",
                                    Style::Tab(a),
                                    "info",
                                    self.text("关于", "About"),
                                    Cmd::About,
                                    c,
                                )
                                .h(px(54.))
                                .flex_col(),
                            ),
                    )
                    .child(content),
            )
            .child(
                row()
                    .h(px(56.))
                    .px(px(12.))
                    .justify_end()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .child(
                        self.btn(
                            "done",
                            Style::Primary,
                            "",
                            self.text("完成", "Done"),
                            Cmd::Dismiss,
                            c,
                        )
                        .h(px(32.))
                        .w(px(72.)),
                    ),
            );
        dialog_overlay(dialog)
    }
}
impl Render for Nexora {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let radius = px(if w.is_maximized() {
            0.
        } else {
            controls::CORNER
        });
        let body = match &self.snapshot {
            Some(s) => self.online(s, c).into_any_element(),
            None => self.login(c).into_any_element(),
        };
        col()
            .relative()
            .size_full()
            .text_size(px(13.))
            .line_height(px(20.))
            .font_family("Microsoft YaHei UI")
            .text_color(rgb(p.text))
            .child(self.title(w, c))
            .child(
                col()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(self.toolbar(c))
                    .child(body)
                    .child(self.footer(radius))
                    .when(self.settings, |d| {
                        d.child(self.dialog(c).rounded_bl(radius).rounded_br(radius))
                    })
                    .when_some(self.member.as_ref(), |d, peer| {
                        d.child(
                            self.member_dialog(peer, c)
                                .rounded_bl(radius)
                                .rounded_br(radius),
                        )
                    })
                    .when_some(self.copied, |d, n| d.child(self.copy_notice(n))),
            )
            .track_focus(&self.dialog_focus)
            .capture_key_down(c.listener(|v, ev: &KeyDownEvent, w, c| {
                if ev.keystroke.key != "escape" || ev.is_held {
                    return;
                }
                let cmd = if v.member.is_some() {
                    Cmd::CloseMember
                } else if v.settings {
                    Cmd::Dismiss
                } else {
                    return;
                };
                c.stop_propagation();
                v.action(cmd, w, c);
            }))
    }
}

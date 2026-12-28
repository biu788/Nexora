use crate::button_content::ButtonContent;
use gpui::{prelude::*, *};
pub(super) const CORNER: f32 = 11.;
pub(super) const INFO_WIDTH: f32 = 22.;
#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub(super) bg: u32,
    pub(super) panel: u32,
    pub(super) head: u32,
    pub(super) line: u32,
    pub(super) hover: u32,
    pub(super) chosen: u32,
    pub(super) text: u32,
    pub(super) muted: u32,
    pub(super) sub: u32,
    pub(super) blue: u32,
    pub(super) good: u32,
    pub(super) warn: u32,
    pub(super) bad: u32,
    pub(super) red_bg: u32,
}
impl Colors {
    pub(super) fn new(light: bool) -> Self {
        if light {
            Self {
                bg: 0xfafbff,
                panel: 0xf5f7fc,
                head: 0xeff3fb,
                line: 0xd9e1f0,
                hover: 0xe5ebf6,
                chosen: 0xdce6ff,
                text: 0x152136,
                muted: 0x354764,
                sub: 0x586b87,
                blue: 0x315ed7,
                good: 0x007763,
                warn: 0x985000,
                bad: 0xb82044,
                red_bg: 0xfde5eb,
            }
        } else {
            Self {
                bg: 0x10141d,
                panel: 0x161c28,
                head: 0x1b2231,
                line: 0x293245,
                hover: 0x222c3e,
                chosen: 0x28375c,
                text: 0xf1f5ff,
                muted: 0xb3bfd4,
                sub: 0x97a7c0,
                blue: 0x91afff,
                good: 0x57d8b0,
                warn: 0xe9bb73,
                bad: 0xff8997,
                red_bg: 0x402634,
            }
        }
    }
}
pub(super) fn row() -> Div {
    div().flex().flex_row().items_center()
}
pub(super) fn col() -> Div {
    div().flex().flex_col()
}
pub(super) fn icon(name: &'static str, size: f32) -> Svg {
    svg().path(name).size(px(size)).flex_shrink_0()
}
pub(super) fn label(value: impl Into<SharedString>) -> Div {
    row()
        .h(px(20.))
        .line_height(px(20.))
        .whitespace_nowrap()
        .child(value.into())
}
#[derive(Clone, Copy)]
pub(super) enum Style {
    Tab(bool),
    Plain,
    Selected,
    Primary,
    Secondary,
    Disconnect,
    Caption,
    Close,
    Toggle(bool),
    Copy,
    Info,
}
pub(super) fn button(
    id: impl Into<ElementId>,
    style: Style,
    p: Colors,
    glyph: &'static str,
    text: &'static str,
) -> Stateful<Div> {
    let (h, sz, fg) = match style {
        Style::Info => (24., 16., p.blue),
        Style::Tab(selected) => (54., 16., if selected { p.blue } else { p.muted }),
        Style::Primary => (42., 18., 0xffffff),
        Style::Secondary => (34., 18., p.text),
        Style::Disconnect => (34., 18., p.bad),
        Style::Caption | Style::Close => (30., 16., p.muted),
        Style::Toggle(_) => (28., 0., p.text),
        Style::Copy => (30., 13., if glyph == "check" { p.good } else { p.blue }),
        Style::Selected => (32., 16., p.blue),
        Style::Plain => (32., 16., p.muted),
    };
    let content = || ButtonContent {
        glyph,
        text: text.into(),
        icon_color: None,
        side: sz,
        font: if matches!(style, Style::Primary) {
            14.
        } else {
            13.
        },
        stacked: matches!(style, Style::Tab(_)),
    };
    let mut b = row()
        .id(id)
        .flex_shrink_0()
        .h(px(h))
        .justify_center()
        .gap(px(6.))
        .line_height(px(20.))
        .text_size(px(13.))
        .text_color(rgb(fg))
        .cursor_pointer();
    b = match style {
        Style::Tab(selected) => b
            .rounded(px(6.))
            .when(selected, |b| b.bg(rgb(p.chosen)))
            .when(!selected, |b| b.hover(|s| s.bg(rgb(p.hover)))),
        Style::Caption => b
            .w(px(if glyph == "sun" || glyph == "moon" {
                30.
            } else {
                38.
            }))
            .rounded(px(7.))
            .hover(|s| s.bg(rgb(p.hover))),
        Style::Close => b
            .w(px(38.))
            .rounded(px(7.))
            .hover(|s| s.bg(rgb(0xc42b38)).text_color(rgb(0xffffff))),
        Style::Toggle(on) => {
            return b.w(px(40.)).child(
                row()
                    .w(px(34.))
                    .h(px(19.))
                    .px(px(3.))
                    .rounded_full()
                    .bg(rgb(if on { 0x506eea } else { p.sub }))
                    .when(on, Styled::justify_end)
                    .child(div().size(px(13.)).rounded_full().bg(rgb(0xffffff))),
            );
        }
        Style::Info => b
            .w(px(INFO_WIDTH))
            .rounded(px(5.))
            .hover(|s| s.bg(rgb(p.chosen))),
        Style::Copy => {
            return b.w(px(28.)).child(
                row()
                    .size(px(22.))
                    .justify_center()
                    .rounded(px(5.))
                    .hover(|s| s.bg(rgb(p.chosen)))
                    .child(content()),
            );
        }
        Style::Primary => b
            .rounded(px(7.))
            .bg(rgb(0x506eea))
            .hover(|s| s.bg(rgb(0x637ef4)))
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(14.)),
        Style::Secondary => b
            .rounded(px(6.))
            .bg(rgb(p.hover))
            .hover(|s| s.bg(rgb(p.chosen))),
        Style::Disconnect => b
            .rounded(px(6.))
            .bg(rgb(p.red_bg))
            .hover(|s| s.bg(rgb(0xc52d43)).text_color(rgb(0xffffff)))
            .active(|s| s.bg(rgb(0xa51d35)).text_color(rgb(0xffffff))),
        Style::Plain => b.rounded(px(6.)).hover(|s| s.bg(rgb(p.hover))),
        Style::Selected => b.rounded(px(6.)).bg(rgb(p.chosen)),
    };
    b.child(content())
}
pub(super) fn quality(ms: Option<u32>, loss: Option<u16>, p: Colors) -> (u32, u32, &'static str) {
    let (delay, bars) = match ms {
        Some(0..=50) => (p.good, "bars4"),
        Some(51..=100) => (p.warn, "bars3"),
        Some(_) => (p.bad, "bars2"),
        None => (p.sub, ""),
    };
    let lost = match loss {
        Some(0..=9) => p.good,
        Some(10..=29) => p.warn,
        Some(_) => p.bad,
        None => p.sub,
    };
    (delay, lost, bars)
}
#[cfg(test)]
mod tests {
    use super::{Colors, quality};
    #[test]
    fn independent_colors() {
        for light in [false, true] {
            let p = Colors::new(light);
            assert_eq!(quality(Some(50), Some(30), p), (p.good, p.bad, "bars4"));
            assert_eq!(quality(Some(101), Some(0), p), (p.bad, p.good, "bars2"));
            assert_eq!(quality(Some(100), Some(10), p), (p.warn, p.warn, "bars3"));
        }
    }
}

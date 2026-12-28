//! One canvas for both parts of a button. Use the painted area, not the SVG
//! viewBox or the font's line box, to center a combined icon and caption.
use gpui::{prelude::*, *};
use std::{cell::RefCell, collections::HashMap};

#[derive(Clone, Copy)]
struct Mark {
    width: f32,
    height: f32,
    x: f32,
    y: f32,
}
fn mark(name: &'static str) -> Mark {
    thread_local! {static CACHE:RefCell<HashMap<&'static str, Mark>>=RefCell::default();}
    CACHE.with_borrow_mut(|cache| {
        *cache.entry(name).or_insert_with(|| {
            let svg = crate::art::Assets.load(name).ok().flatten();
            if let Some(data) = svg
                && let Ok(tree) = usvg::Tree::from_data(&data, &Default::default())
            {
                let b = tree.root().abs_stroke_bounding_box();
                let s = tree.size();
                return Mark {
                    width: b.width() / s.width(),
                    height: b.height() / s.height(),
                    x: (b.x() + b.width() * 0.5) / s.width(),
                    y: (b.y() + b.height() * 0.5) / s.height(),
                };
            }
            Mark {
                width: 1.,
                height: 1.,
                x: 0.5,
                y: 0.5,
            }
        })
    })
}
fn ink(line: &ShapedLine, w: &Window) -> Bounds<Pixels> {
    let mut bounds: Option<Bounds<Pixels>> = None;
    for run in &line.runs {
        for glyph in &run.glyphs {
            if let Some(ch) = line.text.get(glyph.index..).and_then(|s| s.chars().next())
                && !ch.is_whitespace()
                && let Ok(mut b) =
                    w.text_system()
                        .typographic_bounds(run.font_id, line.font_size, ch)
                && b.size.height > px(0.)
            {
                b.origin.x += glyph.position.x;
                bounds = Some(bounds.map_or(b, |old| old.union(&b)));
            }
        }
    }
    bounds.unwrap_or_else(|| {
        Bounds::new(
            point(px(0.), -line.descent),
            size(line.width, line.ascent + line.descent),
        )
    })
}

fn align_y(center: Pixels, b: Bounds<Pixels>, scale: f32) -> (Pixels, Pixels) {
    // Snap only the text baseline. Center the SVG on the same physical rows,
    // even if that places its center between two whole pixels.
    let mid = ((b.top() * scale).round() + (b.bottom() * scale).round()) / 2.;
    let baseline = (center * scale + mid).round();
    (baseline / scale, (baseline - mid) / scale)
}

#[derive(IntoElement)]
pub(super) struct ButtonContent {
    pub(super) glyph: &'static str,
    pub(super) text: SharedString,
    pub(super) icon_color: Option<u32>,
    pub(super) side: f32,
    pub(super) font: f32,
    pub(super) stacked: bool,
}
impl ButtonContent {
    pub(super) fn inline(
        glyph: &'static str,
        color: u32,
        side: f32,
        text: impl Into<SharedString>,
        font: f32,
    ) -> Self {
        Self {
            glyph,
            text: text.into(),
            side,
            font,
            stacked: false,
            icon_color: Some(color),
        }
    }
}
impl RenderOnce for ButtonContent {
    fn render(self, w: &mut Window, _: &mut App) -> impl IntoElement {
        let scale = w.scale_factor();
        let side = px((self.side * scale).round() / scale);
        let style = w.text_style();
        let normal = style.color;
        let line = (!self.text.is_empty()).then(|| {
            w.text_system().shape_line(
                self.text.clone(),
                px(self.font),
                &[style.to_run(self.text.len())],
                None,
            )
        });
        let glyph = (!self.glyph.is_empty()).then(|| mark(self.glyph));
        let text_box = line.as_ref().map(|l| ink(l, w)).unwrap_or_default();
        // CJK labels in a toolbar share one ideographic baseline. Individual
        // character accents should not shift one button relative to its neighbor.
        let common = line.as_ref().and_then(|l| {
            if !self
                .text
                .chars()
                .any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
            {
                return None;
            }
            let id = l.runs.first()?.font_id;
            w.text_system()
                .typographic_bounds(id, l.font_size, '中')
                .ok()
        });
        // The disclosure arrow rotates in place without shifting its label.
        let iw = if matches!(self.glyph, "expand" | "collapse") {
            side * mark("collapse").width
        } else {
            side * glyph.map_or(0., |m| m.width)
        };
        let ih = side * glyph.map_or(0., |m| m.height);
        let gap = if line.is_some() && glyph.is_some() {
            px(7.)
        } else {
            px(0.)
        };
        let tw = text_box.size.width;
        let width = if self.stacked {
            iw.max(tw)
        } else {
            iw + gap + tw
        };
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let center = bounds.center();
                let color = window.text_style().color;
                let mut icon_center = center;
                let mut text_center = center;
                if self.stacked {
                    icon_center.y -= (gap + text_box.size.height) * 0.5;
                    text_center.y += (gap + ih) * 0.5;
                } else if line.is_some() && glyph.is_some() {
                    icon_center.x -= (gap + tw) * 0.5;
                    text_center.x += (gap + iw) * 0.5;
                }
                if let Some(line) = line {
                    let line = if normal == color {
                        line
                    } else {
                        window.text_system().shape_line(
                            self.text.clone(),
                            px(self.font),
                            &[window.text_style().to_run(self.text.len())],
                            None,
                        )
                    };
                    let (baseline, actual) =
                        align_y(text_center.y, common.unwrap_or(text_box), scale);
                    if !self.stacked && common.is_none() {
                        icon_center.y = actual;
                    }
                    // GPUI floors the scaled glyph origin. Guard against float
                    // cancellation placing an integral baseline on the prior row.
                    let origin = point(
                        text_center.x - text_box.center().x,
                        baseline + px(0.001) / scale - line.ascent,
                    );
                    let _ = line.paint(origin, line.ascent + line.descent, window, cx);
                }
                if let Some(m) = glyph {
                    let top_left = icon_center - point(side * m.x, side * m.y);
                    let snapped = top_left.map(|a| (a * scale).round() / scale);
                    let correction =
                        TransformationMatrix::unit().translate((top_left - snapped).scale(scale));
                    let _ = window.paint_svg(
                        Bounds::new(snapped, size(side, side)),
                        self.glyph.into(),
                        correction,
                        self.icon_color.map(|c| Hsla::from(rgb(c))).unwrap_or(color),
                        cx,
                    );
                }
            },
        )
        // Use both edges of the button. Centering a narrow canvas separately
        // rounds its origin again when the two widths have different parity.
        .w(width.ceil().max(side))
        .flex_grow()
        .h_full()
        .flex_shrink_0()
    }
}

/// Center only the visible glyphs, including the ellipsis of a long username.
#[derive(IntoElement)]
pub(super) struct AlignedLabel {
    text: SharedString,
    size: f32,
    tooltip: Option<ElementId>,
}
impl AlignedLabel {
    pub(super) fn new(text: impl Into<SharedString>, size: f32) -> Self {
        Self {
            text: text.into(),
            size,
            tooltip: None,
        }
    }

    pub(super) fn with_tooltip(mut self, id: impl Into<ElementId>) -> Self {
        self.tooltip = Some(id.into());
        self
    }
}

impl RenderOnce for AlignedLabel {
    fn render(self, w: &mut Window, _: &mut App) -> impl IntoElement {
        let font_size = px(self.size);
        let run = w.text_style().to_run(self.text.len());
        let line = w
            .text_system()
            .shape_line(self.text, font_size, &[run], None);
        let width = line.width.ceil();
        canvas(
            move |bounds, w, cx| {
                let scale = w.scale_factor();
                let clipped = (line.width - bounds.size.width) * scale > px(1.);
                // Use the actual laid-out text area, excluding the self badge and action buttons.
                let tip = self.tooltip.filter(|_| clipped).map(|id| {
                    let name = line.text.clone();
                    let mut target = div()
                        .id(id)
                        .size_full()
                        .tooltip(move |window, cx| {
                            let name = name.clone();
                            gpui_component::tooltip::Tooltip::element(move |_, _| {
                                div()
                                    .max_w(px(280.))
                                    .whitespace_normal()
                                    .child(name.clone())
                            })
                            .build(window, cx)
                        })
                        .into_any_element();
                    target.prepaint_as_root(
                        bounds.origin,
                        bounds.size.map(AvailableSpace::Definite),
                        w,
                        cx,
                    );
                    target
                });
                (line, clipped, tip)
            },
            move |bounds, (line, clipped, tip), w, cx| {
                if let Some(mut target) = tip {
                    target.paint(w, cx);
                }
                let scale = w.scale_factor();
                let line = if clipped {
                    let style = w.text_style();
                    let mut runs = vec![style.to_run(line.text.len())];
                    let visible = cx
                        .text_system()
                        .line_wrapper(style.font(), font_size)
                        .truncate_line(line.text.clone(), bounds.size.width, "…", &mut runs);
                    w.text_system().shape_line(visible, font_size, &runs, None)
                } else {
                    line
                };
                let ink = ink(&line, w);
                let (baseline, _) = align_y(bounds.center().y, ink, scale);
                let origin = point(
                    bounds.center().x - ink.center().x,
                    baseline + px(0.001) / scale - line.ascent,
                );
                let _ = line.paint(origin, line.ascent + line.descent, w, cx);
            },
        )
        .min_w_0()
        .w(width)
        .h_full()
    }
}

#[cfg(test)]
mod tests {
    use super::align_y;
    use gpui::{Bounds, point, px, size};
    #[test]
    fn ink_and_icon_share_the_same_center() {
        for dpi in [1., 1.25, 1.5, 1.75, 2.] {
            for height in [12., 13., 14., 15.] {
                let b = Bounds::new(point(px(0.), px(-2.)), size(px(26.), px(height)));
                let (base, y) = align_y(px(17.), b, dpi);
                let mid = base * dpi - ((b.top() * dpi).round() + (b.bottom() * dpi).round()) / 2.;
                assert!((mid - y * dpi).abs() < px(0.001));
                assert!(((y - px(17.)) * dpi).abs() <= px(0.501));
            }
        }
    }
}

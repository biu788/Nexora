use crate::art::{HUB, NODES};
use gpui::{prelude::*, *};
use std::time::Instant;
pub(super) struct Mesh {
    start: Instant,
    running: bool,
}
impl Mesh {
    pub(super) fn new() -> Self {
        Self {
            start: Instant::now(),
            running: false,
        }
    }
    pub(super) fn set_running(&mut self, run: bool, cx: &mut Context<Self>) {
        if self.running != run {
            self.running = run;
            cx.notify();
        }
    }
}
impl Render for Mesh {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let view = div()
            .relative()
            .w(px(136.))
            .h(px(96.))
            .flex_shrink_0()
            .child(
                img(ImageSource::Resource(Resource::Embedded("mesh.svg".into())))
                    .w(px(136.))
                    .h(px(96.)),
            );
        if !self.running {
            return view;
        }
        window.request_animation_frame();
        let start = self.start;
        view.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, win, _| {
                    let t = start.elapsed().as_secs_f64();
                    let mut light = |a: (f32, f32), b: (f32, f32), progress: f64, solid: bool| {
                        if progress >= 1. {
                            return;
                        }
                        let length = (a.0 - b.0).hypot(a.1 - b.1);
                        let advance = progress as f32 * length;
                        for (i, color) in [0xedffffefu32, 0x58ffe2b0, 0x59bcff60]
                            .into_iter()
                            .enumerate()
                        {
                            let d = advance - i as f32 * if solid { 2.2 } else { 5.5 };
                            if d <= 0. || d >= length {
                                continue;
                            }
                            let f = d / length;
                            let radius = px(if solid { 1.3 } else { 1. });
                            let center = bounds.origin
                                + point(px(a.0 + (b.0 - a.0) * f), px(a.1 + (b.1 - a.1) * f));
                            // Fade while crossing the gaps instead of jumping to the next dash.
                            let strength = if solid {
                                1.
                            } else {
                                0.68 + 0.32 * ((d - 1.15) * std::f32::consts::TAU / 5.5).cos()
                            };
                            let edge = (d.min(length - d) / 3.).min(1.);
                            let alpha = ((color & 255) as f32 * edge * strength).round() as u32;
                            let box_ = Bounds::centered_at(center, size(radius * 2., radius * 2.));
                            win.paint_quad(
                                fill(box_, rgba((color & 0xffffff00) | alpha)).corner_radii(radius),
                            );
                        }
                    };
                    let spokes = NODES.len();
                    let links = spokes * (spokes - 1) / 2;
                    let mut k = 0;
                    for (i, &node) in NODES.iter().enumerate() {
                        let (a, b) = if i % 2 == 0 { (node, HUB) } else { (HUB, node) };
                        light(
                            a,
                            b,
                            (t / 4.6 + ((i * 3) % spokes) as f64 / spokes as f64).fract() / 0.28,
                            true,
                        );
                        for &other in &NODES[..i] {
                            light(
                                node,
                                other,
                                (t / 8.4 + ((k * 8) % links) as f64 / links as f64).fract() / 0.18,
                                false,
                            );
                            k += 1;
                        }
                    }
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
    }
}

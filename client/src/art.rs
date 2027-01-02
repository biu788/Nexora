use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

pub(super) struct Assets;
impl AssetSource for Assets {
    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(vec![])
    }
    fn load(&self, name: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let path = match name {
            "logo.svg" => return Ok(Some(Cow::Borrowed(include_bytes!("../../assets/logo.svg")))),
            "wave.svg" => return Ok(Some(Cow::Borrowed(include_bytes!("../../assets/wave.svg")))),
            "mesh.svg" => return Ok(Some(Cow::Owned(mesh().into_bytes()))),
            "close" => "M6 6L18 18M18 6L6 18",
            "ban" => "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM5.6 5.6l12.8 12.8",
            "min" => "M5 12H19",
            "max" => "M5 5H19V19H5Z",
            "restore" => "M8 8h11V19H8zM5 15V5h10",
            "sun" => {
                "M16.5 12a4.5 4.5 0 1 1-9 0 4.5 4.5 0 1 1 9 0ZM12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5"
            }
            "moon" => "M20 15A9 9 0 0 1 9 3a9 9 0 1 0 11 12Z",
            "gear" => {
                "M4 7h6m4 0h6M4 17h10m4 0h2M12 5a2 2 0 1 0 0 4 2 2 0 1 0 0-4M16 15a2 2 0 1 0 0 4 2 2 0 1 0 0-4"
            }
            "server" => {
                "M5 3h14q2 0 2 2v3q0 2-2 2H5q-2 0-2-2V5q0-2 2-2ZM5 14h14q2 0 2 2v3q0 2-2 2H5q-2 0-2-2v-3q0-2 2-2ZM7 6.5h.1M7 17.5h.1"
            }
            "leave" => "M10 4H6q-2 0-2 2v12q0 2 2 2h4m-1-8h12m-5-5 5 5-5 5",
            "key" => "M14 13a5 5 0 1 0-3-3L3 18v3h4v-2h3v-2Z M16 8h.2",
            "go" => "M4 12h16m-6-6 6 6-6 6",
            "expand" => "M9 5l7 7-7 7",
            "collapse" => "M5 9l7 7 7-7",
            "info" => "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM12 11v5M12 7.5v.25",
            "status" => return Ok(Some(Cow::Borrowed(br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><circle cx="12" cy="12" r="11" fill="white"/></svg>"#))),
            "people" => {
                "M16 20v-2q0-4-7-4t-7 4v2M13 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M17 4q5 3 0 6M18 14q4 1 4 6"
            }
            "copy" => {
                "M10 9h9q2 0 2 2v8q0 2-2 2h-9q-2 0-2-2v-8q0-2 2-2ZM5 15q-2 0-2-2V5q0-2 2-2h8q2 0 2 2v1"
            }
            "check" => "M4 12l5 5L20 6",
            "traffic" => "M3 12h4l3-8 4 16 3-8h4",
            "up" => "M12 21V4m-7 7 7-7 7 7",
            "down" => "M12 3v17m-7-7 7 7 7-7",
            "bars4" => "M3 21v-3m6 3v-7m6 7V9m6 12V3",
            "bars3" => "M3 21v-3m6 3v-7m6 7V9",
            "bars2" => "M3 21v-3m6 3v-7",
            _ => return Ok(None),
        };
        Ok(Some(Cow::Owned(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none" d="{path}"/></svg>"#).into_bytes())))
    }
}
pub(super) const NODES: [(f32, f32); 7] = [
    (10., 49.),
    (39., 19.),
    (83., 11.),
    (118., 32.),
    (125., 65.),
    (83., 83.),
    (34., 74.),
];
pub(super) const HUB: (f32, f32) = (70., 46.);
fn mesh() -> String {
    use std::fmt::Write;
    let (cx, cy) = HUB;
    let mut s = String::from(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="136" height="96"><defs><radialGradient id="glow"><stop stop-color="#54bbff" stop-opacity=".74"/><stop offset="1" stop-color="#54bbff" stop-opacity="0"/></radialGradient></defs><path d="M"##,
    );
    for (x, y) in NODES {
        let _ = write!(s, "{x} {y} ");
    }
    s.push_str(r##"Z" fill="#599bff" opacity=".09"/>"##);
    for (i, &(x, y)) in NODES.iter().enumerate() {
        for &(a, b) in &NODES[..i] {
            let _ = write!(
                s,
                r##"<path d="M{x} {y}L{a} {b}" stroke="#869ff7" stroke-dasharray="2.3 3.2" opacity=".54"/>"##
            );
        }
        let _ = write!(
            s,
            r##"<path d="M{x} {y}L{cx} {cy}" stroke="#58afff" opacity=".78"/>"##
        );
    }
    for (i, &(x, y)) in NODES.iter().enumerate() {
        let c = if i % 3 == 0 { "#ab91ff" } else { "#6ecaff" };
        let _ = write!(
            s,
            r##"<g transform="translate({x} {y})"><circle r="7" fill="url(#glow)"/><circle r="2.8" fill="{c}"/><circle r="1.35" fill="#e3f8ff"/></g>"##
        );
    }
    let _ = write!(
        s,
        r##"<g transform="translate({cx} {cy})"><circle r="14" fill="url(#glow)"/><path d="M0 -11 Q1 -1 10 0 Q1 1 0 11 Q-1 1 -10 0 Q-1 -1 0 -11Z" fill="#f0fdff" stroke="#7edaff"/></g></svg>"##
    );
    s
}

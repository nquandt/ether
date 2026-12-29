//! The colors of the logo: an owner sets them for the whole deployment, so
//! people who use more than one Ether see which one a tab or an app on the
//! home screen is ([`ether_data::types::LogoColors`]).
//!
//! With colors set, the node draws the icons itself: the tab icon, the icons
//! of the manifest and the one that iOS takes. Without, the files of the web
//! build are served as they are (`web/scripts/icons.mjs` drew them; the mark
//! here is the same line). The icons need no session, because a browser asks
//! for them before a sign-in and without its cookies.

use std::io::Write;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::app::App;
use ether_data::types::LogoColors;

/// The mark on its 32 grid (the same path as `web/src/ui/Logo.tsx`).
const MARK: &str =
    "M4.5 22C12 22 22.5 18.5 22.5 11.5A6.5 6.5 0 0 0 9.5 11.5C9.5 19.5 14 25.5 23 25.5";
/// The width of its line.
const WIDTH: f32 = 3.75;
/// The shift that centers it across.
const SHIFT: f32 = 2.25;
/// The side of the tile that the icons are drawn on.
const TILE: f32 = 512.0;
/// The mark's scale on an app icon: inside the safe zone of a maskable icon.
const APP: f32 = 11.5;
/// The mark's scale on a tab icon, larger so that it is clear at 16 px.
const TAB: f32 = 14.0;
/// The corner radius of a tile that no platform cuts itself.
const ROUND: f32 = 112.0;

const MANIFEST: &str = "/manifest.webmanifest";

/// One icon file: its scale of the mark, its corners, and its side in pixels
/// (none for an SVG).
struct Icon {
    scale: f32,
    radius: f32,
    px: Option<usize>,
}

fn icon(path: &str) -> Option<Icon> {
    let (scale, radius, px) = match path {
        "/favicon.svg" => (TAB, ROUND, None),
        "/favicon-16.png" => (TAB, ROUND, Some(16)),
        "/favicon-32.png" => (TAB, ROUND, Some(32)),
        "/icon.svg" => (APP, ROUND, None),
        "/icon-192.png" => (APP, ROUND, Some(192)),
        "/icon-512.png" => (APP, ROUND, Some(512)),
        // The platform cuts its own shape, so the tile fills the square.
        "/icon-maskable.svg" => (APP, 0.0, None),
        "/icon-maskable-512.png" => (APP, 0.0, Some(512)),
        // iOS rounds the corners and shows transparency as black.
        "/apple-touch-icon.png" => (APP, 0.0, Some(180)),
        _ => return None,
    };
    Some(Icon { scale, radius, px })
}

/// Answers the icons and the manifest in the deployment's colors; every other
/// file, and everything while no colors are set, comes from the web build.
pub async fn layer(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    let icon = icon(&path);
    if (icon.is_none() && path != MANIFEST) || !matches!(*req.method(), Method::GET | Method::HEAD)
    {
        return next.run(req).await;
    }
    let colors = match app.deployment().await {
        Ok(d) => d.and_then(|d| d.logo),
        // Not the default icons: a browser would keep the wrong ones.
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let Some(colors) = colors else {
        return next.run(req).await;
    };
    let (kind, body) = match icon {
        Some(i) => match i.px {
            Some(px) => ("image/png", png(&colors, &i, px)),
            None => ("image/svg+xml", svg(&colors, &i).into_bytes()),
        },
        None => {
            let Some(body) = manifest(&app, &colors).await else {
                return next.run(req).await;
            };
            ("application/manifest+json", body)
        }
    };
    (
        [
            (CONTENT_TYPE, kind),
            (CACHE_CONTROL, "no-store"),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
        .into_response()
}

/// The manifest of the build, with the colors in the address of each icon: an
/// installed app gets a new icon only when its address changes.
async fn manifest(app: &App, colors: &LogoColors) -> Option<Vec<u8>> {
    let file = app.web_dir.as_ref()?.join(&MANIFEST[1..]);
    let mut m: serde_json::Value =
        serde_json::from_slice(&tokio::fs::read(file).await.ok()?).ok()?;
    let version = format!("?v={}-{}", &colors.background[1..], &colors.mark[1..]);
    for i in m.get_mut("icons")?.as_array_mut()? {
        if let Some(src) = i["src"].as_str() {
            i["src"] = format!("{src}{version}").into();
        }
    }
    serde_json::to_vec(&m).ok()
}

/// A color as `#rrggbb` in small letters; none if it is not one. The colors go
/// into SVG text, so nothing else may pass.
pub fn hex(color: &str) -> Option<String> {
    let c = color.trim().to_ascii_lowercase();
    let digits = c.strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then_some(c)
}

fn rgb(color: &str) -> [f32; 3] {
    let n = u32::from_str_radix(color.trim_start_matches('#'), 16).unwrap_or(0);
    [16, 8, 0].map(|s| ((n >> s) & 255) as f32)
}

fn svg(c: &LogoColors, i: &Icon) -> String {
    let at = (TILE - 32.0 * i.scale) / 2.0;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">
<rect width="512" height="512" rx="{}" fill="{}"/>
<g transform="translate({at} {at}) scale({}) translate({SHIFT} 0)"><path d="{MARK}" fill="none" stroke="{}" stroke-width="{WIDTH}" stroke-linecap="round" stroke-linejoin="round"/></g>
</svg>
"#,
        i.radius, c.background, i.scale, c.mark
    )
}

/// The mark's line on its 32 grid, cut into short pieces.
fn line() -> Vec<(f32, f32)> {
    const N: usize = 48;
    let mut pts = vec![(4.5, 22.0)];
    let cubic = |a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)| {
        (1..=N)
            .map(|i| {
                let t = i as f32 / N as f32;
                let u = 1.0 - t;
                let f = |a: f32, b: f32, c: f32, d: f32| {
                    u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
                };
                (f(a.0, b.0, c.0, d.0), f(a.1, b.1, c.1, d.1))
            })
            .collect::<Vec<_>>()
    };
    pts.extend(cubic((4.5, 22.0), (12.0, 22.0), (22.5, 18.5), (22.5, 11.5)));
    // The arc: center (16, 11.5), radius 6.5, over the top to the left.
    pts.extend((1..=N).map(|i| {
        let a = -std::f32::consts::PI * i as f32 / N as f32;
        (16.0 + 6.5 * a.cos(), 11.5 + 6.5 * a.sin())
    }));
    pts.extend(cubic((9.5, 11.5), (9.5, 19.5), (14.0, 25.5), (23.0, 25.5)));
    pts
}

/// The icon as an RGBA PNG, `px` wide. Each pixel is covered by its distance
/// to the line and to the edge of the tile, so the edges are smooth.
fn png(c: &LogoColors, i: &Icon, px: usize) -> Vec<u8> {
    let k = px as f32 / TILE;
    let at = (TILE - 32.0 * i.scale) / 2.0;
    let half = WIDTH * i.scale * k / 2.0;
    let pts: Vec<(f32, f32)> = line()
        .into_iter()
        .map(|(x, y)| ((at + (x + SHIFT) * i.scale) * k, (at + y * i.scale) * k))
        .collect();
    // How much of each pixel the line covers: each piece reaches only the
    // pixels near it.
    let mut ink = vec![0f32; px * px];
    let reach = half + 1.0;
    for w in pts.windows(2) {
        let ((ax, ay), (bx, by)) = (w[0], w[1]);
        let (dx, dy) = (bx - ax, by - ay);
        let len = (dx * dx + dy * dy).max(f32::EPSILON);
        let span = |a: f32, b: f32| {
            let lo = (a.min(b) - reach).floor().max(0.0) as usize;
            lo..((a.max(b) + reach).ceil().max(0.0) as usize).min(px)
        };
        for y in span(ay, by) {
            for x in span(ax, bx) {
                let (cx, cy) = (x as f32 + 0.5 - ax, y as f32 + 0.5 - ay);
                let t = ((cx * dx + cy * dy) / len).clamp(0.0, 1.0);
                let far = (cx - t * dx).hypot(cy - t * dy);
                let cover = (half - far + 0.5).clamp(0.0, 1.0);
                let p = &mut ink[y * px + x];
                *p = p.max(cover);
            }
        }
    }
    let (back, mark) = (rgb(&c.background), rgb(&c.mark));
    let r = i.radius * k;
    let mut rows = Vec::with_capacity(px * (1 + px * 4));
    for y in 0..px {
        rows.push(0); // no filter
        for x in 0..px {
            let lit = ink[y * px + x];
            for n in 0..3 {
                rows.push((back[n] + (mark[n] - back[n]) * lit).round() as u8);
            }
            let edge = |v: usize| {
                let v = v as f32 + 0.5;
                v - v.clamp(r, px as f32 - r)
            };
            let tile = if r > 0.0 {
                (r - edge(x).hypot(edge(y)) + 0.5).clamp(0.0, 1.0)
            } else {
                1.0
            };
            rows.push((tile * 255.0).round() as u8);
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&rows).expect("memory takes every write");
    let data = z.finish().expect("memory takes every write");

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(data);
        out.extend(crc.sum().to_be_bytes());
    };
    let side = (px as u32).to_be_bytes();
    // 8 bits per channel, RGBA.
    chunk(b"IHDR", &[&side[..], &side[..], &[8, 6, 0, 0, 0]].concat());
    chunk(b"IDAT", &data);
    chunk(b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// The pixels of a PNG that [`png`] wrote, as RGBA.
    fn pixels(png: &[u8], px: usize) -> Vec<[u8; 4]> {
        let len = u32::from_be_bytes(png[33..37].try_into().unwrap()) as usize;
        assert_eq!(&png[37..41], b"IDAT");
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&png[41..41 + len])
            .read_to_end(&mut raw)
            .unwrap();
        raw.chunks(1 + px * 4)
            .flat_map(|row| row[1..].chunks(4).map(|p| p.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn a_color_is_six_hex_digits_and_nothing_else() {
        assert_eq!(hex(" #1A2b3C ").as_deref(), Some("#1a2b3c"));
        for bad in [
            "",
            "red",
            "#fff",
            "1a2b3c",
            "#1a2b3g",
            "#1a2b3c\"/>",
            "#é2b3c",
        ] {
            assert_eq!(hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_icons_have_the_colors_of_the_deployment() {
        let c = LogoColors {
            background: "#cc0033".into(),
            mark: "#ffffff".into(),
        };
        for (path, size, corner) in [
            ("/icon-192.png", 192, 0),
            ("/icon-maskable-512.png", 512, 255),
            ("/apple-touch-icon.png", 180, 255),
            ("/favicon-32.png", 32, 0),
        ] {
            let i = icon(path).unwrap();
            assert_eq!(i.px, Some(size));
            let p = pixels(&png(&c, &i, size), size);
            assert_eq!(p.len(), size * size);
            assert_eq!(p[0][3], corner, "{path}: the corner");
            // Above the mark: the tile. The start of the line: the mark.
            assert_eq!(
                p[size / 24 * size + size / 2],
                [0xcc, 0, 0x33, 255],
                "{path}"
            );
            let at = |v: f32| {
                let o = (TILE - 32.0 * i.scale) / 2.0;
                ((o + v * i.scale) * size as f32 / TILE) as usize
            };
            let start = p[at(22.0) * size + at(4.5 + SHIFT)];
            assert_eq!(start, [255, 255, 255, 255], "{path}");
        }
        let s = svg(&c, &icon("/favicon.svg").unwrap());
        assert!(s.contains(r##"fill="#cc0033""##) && s.contains(r##"stroke="#ffffff""##));
    }
}

//! Saving the picture as a PNG and copying it as a picture: which area and
//! size, and the thread that draws and encodes it.

use std::path::Path;
use std::sync::Arc;

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg;
use winit::event_loop::EventLoopProxy;

use crate::AppEvent;
use crate::render;
use crate::view::View;

/// The sizes offered, as multiples of the area's own size.
pub const SCALES: [u32; 3] = [1, 2, 4];
/// The largest picture made, on its longest side and in all, in pixels.
/// 64 million pixels take 256 MB while they are drawn.
const MAX_SIDE: f32 = 16_384.0;
const MAX_PIXELS: f32 = 64.0 * 1024.0 * 1024.0;
/// Past this many pixels a save or copy takes long enough to say it is working.
const BIG_PIXELS: u64 = 8 * 1024 * 1024;

/// What part of the picture a PNG shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportArea {
    /// The page: the SVG's width and height, as Inkscape exports by default.
    Page,
    /// Everything the SVG draws, page included.
    Drawing,
    /// The window's view, as it is on screen, without the UI.
    Screen,
}

impl ExportArea {
    pub const ALL: [ExportArea; 3] = [ExportArea::Page, ExportArea::Drawing, ExportArea::Screen];

    pub fn label(self) -> &'static str {
        match self {
            ExportArea::Page => "Page",
            ExportArea::Drawing => "Whole drawing",
            ExportArea::Screen => "What's on screen",
        }
    }

    /// Its name in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            ExportArea::Page => "page",
            ExportArea::Drawing => "drawing",
            ExportArea::Screen => "screen",
        }
    }

    pub fn from_key(key: &str) -> Option<ExportArea> {
        ExportArea::ALL.into_iter().find(|area| area.key() == key)
    }
}

/// What the open picture is, as far as an export needs to know.
#[derive(Debug, Clone, Copy)]
pub struct Picture {
    /// The page size in CSS pixels.
    pub size: (f32, f32),
    /// Maps tree coordinates to picture coordinates.
    pub base: Transform,
    /// Everything drawn, page included, when it reaches outside the page.
    pub bounds: Option<(f32, f32, f32, f32)>,
    pub view: View,
    /// The window's inner size, in physical pixels.
    pub viewport: (u32, u32),
}

/// How to draw an export: from tree coordinates into an image of `size`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    pub transform: Transform,
    pub size: (u32, u32),
    /// True when the area was too big to make at its own size, so it was made smaller.
    pub shrunk: bool,
}

/// Whether `area` is worth offering: "Whole drawing" only when the drawing
/// reaches outside the page, since it would be the page otherwise.
pub fn offers(area: ExportArea, picture: &Picture) -> bool {
    area != ExportArea::Drawing || picture.bounds.is_some()
}

/// How to draw `area` at `scale` times its size, or None when the area isn't
/// offered or the image would be too big. At 1x, an area too big to make,
/// like a drawing that reaches far outside its page, is made as big as it
/// can be instead.
pub fn plan(area: ExportArea, scale: u32, picture: &Picture) -> Option<Plan> {
    if !offers(area, picture) {
        return None;
    }
    let k = scale as f32;
    let zoom = Transform::from_scale(k, k);
    let (transform, (w, h)) = match area {
        ExportArea::Page => (zoom.pre_concat(picture.base), picture.size),
        ExportArea::Drawing => {
            let (x, y, w, h) = picture.bounds?;
            (zoom.pre_translate(-x, -y).pre_concat(picture.base), (w, h))
        }
        ExportArea::Screen => {
            let (w, h) = picture.viewport;
            (zoom.pre_concat(picture.view.transform()).pre_concat(picture.base), (w as f32, h as f32))
        }
    };
    let (mut transform, mut w, mut h) = (transform, w * k, h * k);
    let fits = |w: f32, h: f32| w <= MAX_SIDE && h <= MAX_SIDE && w * h <= MAX_PIXELS;
    let shrunk = scale == 1 && w > 0.0 && h > 0.0 && !fits(w, h);
    if shrunk {
        // A little under the limits, so rounding up can't go over them.
        let fit = (MAX_SIDE / w).min(MAX_SIDE / h).min((MAX_PIXELS / (w * h)).sqrt()) * 0.999;
        transform = transform.post_scale(fit, fit);
        (w, h) = (w * fit, h * fit);
    }
    // A part pixel still gets drawn, but rounding error doesn't add a row.
    let (w, h) = ((w - 0.01).ceil(), (h - 0.01).ceil());
    (w >= 1.0 && h >= 1.0 && fits(w, h)).then_some(Plan { transform, size: (w as u32, h as u32), shrunk })
}

/// The file name a save suggests: `platforms.png`, or `platforms@2x.png` for a bigger size.
pub fn file_name(name: &str, scale: u32) -> String {
    let stem = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && matches!(ext.to_ascii_lowercase().as_str(), "svg" | "svgz") => stem,
        _ => name,
    };
    if scale == 1 { format!("{stem}.png") } else { format!("{stem}@{scale}x.png") }
}

/// How a save or copy went.
pub enum Outcome {
    /// It is big and will take a moment; this says what is happening.
    Working(String),
    /// The PNG was saved under this file name.
    Saved(String),
    /// The picture is ready to go on the clipboard, as PNG bytes and pixels.
    Copy { png: Vec<u8>, image: Pixmap },
    /// The save dialog was closed without a file.
    Cancelled,
    /// A plain message for the user.
    Failed(String),
}

/// Draws the picture and encodes it as a PNG.
fn draw(tree: &usvg::Tree, plan: Plan) -> Result<(Vec<u8>, Pixmap), String> {
    let (w, h) = plan.size;
    let image = render::render_image(tree, plan.transform, plan.size).ok_or_else(|| {
        eprintln!("could not allocate a {w}x{h} export");
        format!("There isn't enough memory to make a {w} × {h} picture.")
    })?;
    let png = image.encode_png().map_err(|e| {
        eprintln!("could not encode PNG: {e}");
        "The picture couldn't be made.".to_owned()
    })?;
    Ok((png, image))
}

fn is_big(plan: Plan) -> bool {
    u64::from(plan.size.0) * u64::from(plan.size.1) > BIG_PIXELS
}

/// Asks where to save with `dialog`, then draws and saves the PNG there, on
/// its own thread. Sends `AppEvent::Exported` with how it went.
pub fn spawn_save(tree: Arc<usvg::Tree>, plan: Plan, dialog: rfd::FileDialog, proxy: EventLoopProxy<AppEvent>) -> std::io::Result<()> {
    std::thread::Builder::new().name("export".into()).spawn(move || {
        let Some(path) = dialog.save_file() else {
            let _ = proxy.send_event(AppEvent::Exported(Outcome::Cancelled));
            return;
        };
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        if is_big(plan) {
            let _ = proxy.send_event(AppEvent::Exported(Outcome::Working(format!("Saving {name}…"))));
        }
        let outcome = match draw(&tree, plan).and_then(|(png, _)| write(&path, &png)) {
            Ok(()) => Outcome::Saved(name),
            Err(message) => Outcome::Failed(message),
        };
        let _ = proxy.send_event(AppEvent::Exported(outcome));
    })?;
    Ok(())
}

fn write(path: &Path, png: &[u8]) -> Result<(), String> {
    std::fs::write(path, png).map_err(|e| {
        eprintln!("could not write {}: {e}", path.display());
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            "The picture couldn't be saved there: no permission.".to_owned()
        } else {
            "The picture couldn't be saved.".to_owned()
        }
    })
}

/// Draws the picture for the clipboard on its own thread, and sends it back
/// as `AppEvent::Exported`, since the clipboard is set from the window's thread.
pub fn spawn_copy(tree: Arc<usvg::Tree>, plan: Plan, proxy: EventLoopProxy<AppEvent>) -> std::io::Result<()> {
    if is_big(plan) {
        let _ = proxy.send_event(AppEvent::Exported(Outcome::Working("Copying the picture…".into())));
    }
    std::thread::Builder::new().name("export".into()).spawn(move || {
        let outcome = match draw(&tree, plan) {
            Ok((png, image)) => Outcome::Copy { png, image },
            Err(message) => Outcome::Failed(message),
        };
        let _ = proxy.send_event(AppEvent::Exported(outcome));
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture() -> Picture {
        Picture {
            size: (1920.0, 1080.0),
            base: Transform::identity(),
            bounds: Some((-100.0, -50.0, 2100.0, 1200.0)),
            view: View { scale: 0.5, tx: 30.0, ty: 20.0 },
            viewport: (1200, 800),
        }
    }

    fn maps(plan: Plan, from: (f32, f32)) -> (f32, f32) {
        let mut p = [resvg::tiny_skia::Point::from_xy(from.0, from.1)];
        plan.transform.map_points(&mut p);
        (p[0].x, p[0].y)
    }

    #[test]
    fn page_is_the_svg_size_times_the_scale() {
        let p = plan(ExportArea::Page, 1, &picture()).unwrap();
        assert_eq!(p.size, (1920, 1080));
        assert_eq!(maps(p, (1920.0, 1080.0)), (1920.0, 1080.0));
        let p = plan(ExportArea::Page, 2, &picture()).unwrap();
        assert_eq!(p.size, (3840, 2160));
        assert_eq!(maps(p, (10.0, 5.0)), (20.0, 10.0));
    }

    #[test]
    fn drawing_starts_at_its_top_left_corner() {
        let p = plan(ExportArea::Drawing, 2, &picture()).unwrap();
        assert_eq!(p.size, (4200, 2400));
        assert_eq!(maps(p, (-100.0, -50.0)), (0.0, 0.0));
        assert_eq!(maps(p, (0.0, 0.0)), (200.0, 100.0));
        // Without anything outside the page it would be the page, so it isn't offered.
        let on_page = Picture { bounds: None, ..picture() };
        assert!(!offers(ExportArea::Drawing, &on_page));
        assert_eq!(plan(ExportArea::Drawing, 1, &on_page), None);
    }

    #[test]
    fn screen_is_the_window_as_shown() {
        let p = plan(ExportArea::Screen, 1, &picture()).unwrap();
        assert_eq!(p.size, (1200, 800));
        // The page's corner is where the view puts it.
        assert_eq!(maps(p, (0.0, 0.0)), (30.0, 20.0));
        let p = plan(ExportArea::Screen, 4, &picture()).unwrap();
        assert_eq!(p.size, (4800, 3200));
        assert_eq!(maps(p, (0.0, 0.0)), (120.0, 80.0));
    }

    #[test]
    fn fractional_sizes_round_up_and_huge_ones_are_refused() {
        let odd = Picture { size: (100.5, 0.2), ..picture() };
        assert_eq!(plan(ExportArea::Page, 1, &odd).unwrap().size, (101, 1));
        let big = Picture { size: (8000.0, 8000.0), ..picture() };
        assert!(!plan(ExportArea::Page, 1, &big).unwrap().shrunk);
        // 16000 px on a side would fit, but not 256 million pixels in all.
        assert_eq!(plan(ExportArea::Page, 2, &big), None);
        let long = Picture { size: (9000.0, 10.0), ..picture() };
        assert_eq!(plan(ExportArea::Page, 2, &long), None);
        let wide = Picture { size: (16_384.0, 4.0), ..picture() };
        assert!(plan(ExportArea::Page, 1, &wide).is_some());
        let empty = Picture { viewport: (0, 0), ..picture() };
        assert_eq!(plan(ExportArea::Screen, 1, &empty), None);
    }

    #[test]
    fn too_big_at_1x_is_made_smaller() {
        // Like platforms.svg: a drawing far outside its 1920x1080 page.
        let wide = Picture { bounds: Some((-4724.0, -5243.0, 18681.0, 8069.0)), ..picture() };
        let p = plan(ExportArea::Drawing, 1, &wide).unwrap();
        assert!(p.shrunk);
        let (w, h) = p.size;
        assert!(w <= 16_384 && h <= 16_384 && u64::from(w) * u64::from(h) <= 64 * 1024 * 1024, "{w}x{h}");
        // Same shape, and the drawing's corners land on the image's.
        assert!(((w as f32 / h as f32) - 18681.0 / 8069.0).abs() < 0.01);
        let (x, y) = maps(p, (-4724.0, -5243.0));
        assert!(x.abs() < 0.01 && y.abs() < 0.01);
        let (x, y) = maps(p, (18681.0 - 4724.0, 8069.0 - 5243.0));
        assert!((x - w as f32).abs() < 1.0 && (y - h as f32).abs() < 1.0, "{x}, {y}");
        // Bigger sizes aren't shrunk; they are refused.
        assert_eq!(plan(ExportArea::Drawing, 2, &wide), None);
    }

    #[test]
    fn file_names_say_the_size() {
        assert_eq!(file_name("platforms.svg", 1), "platforms.png");
        assert_eq!(file_name("platforms - Copy.svg", 2), "platforms - Copy@2x.png");
        assert_eq!(file_name("icon.SVGZ", 4), "icon@4x.png");
        assert_eq!(file_name("notes.txt", 1), "notes.txt.png");
        assert_eq!(file_name(".svg", 1), ".svg.png");
    }

    #[test]
    fn areas_round_trip_through_their_keys() {
        for area in ExportArea::ALL {
            assert_eq!(ExportArea::from_key(area.key()), Some(area));
        }
        assert_eq!(ExportArea::from_key("nope"), None);
    }
}

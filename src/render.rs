//! The render worker thread, plus the cheap preview blit used while the view moves.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use resvg::tiny_skia::{IntSize, Pixmap, PixmapMut, Transform};
use resvg::usvg;
use winit::event_loop::EventLoopProxy;

use crate::AppEvent;
use crate::view::View;

/// The fewest rows a strip gets, so small renders don't pay for threads.
const MIN_STRIP_ROWS: usize = 32;
/// The most threads one render uses.
const MAX_THREADS: usize = 8;

/// What fills the area behind the picture. Colors are 0x00RRGGBB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    Solid(u32),
    /// Squares of `cell` pixels, lined up with the picture's top left corner.
    Checker { light: u32, dark: u32, cell: u32 },
}

/// The window color around the picture, and the fill behind it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backdrop {
    pub canvas: u32,
    pub picture: Fill,
}

/// A request to draw `tree` with `view` into a `width` × `height` window.
pub struct Job {
    pub generation: u64,
    pub doc: u64,
    pub tree: Arc<usvg::Tree>,
    /// Maps tree coordinates to picture coordinates.
    pub base: Transform,
    /// The picture's size in CSS pixels, so the backdrop knows where it is.
    pub picture_size: (f32, f32),
    pub view: View,
    pub width: u32,
    pub height: u32,
    pub backdrop: Backdrop,
    /// Set to stop the render early, when it is no longer wanted. A stopped
    /// render sends nothing.
    pub stop: Option<Arc<AtomicBool>>,
    /// True for work done ahead in the background, which leaves most threads
    /// to the renders the user is waiting for.
    pub idle: bool,
}

impl Job {
    fn stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|stop| stop.load(Ordering::Relaxed))
    }
}

/// A finished render: window pixels as 0x00RRGGBB, for the view it was drawn at.
pub struct Frame {
    pub generation: u64,
    pub doc: u64,
    pub view: View,
    pub width: u32,
    pub height: u32,
    pub backdrop: Backdrop,
    pub pixels: Vec<u32>,
    pub took: Duration,
}

/// Which window pixel the color picker asks about, and for which picture and view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PickKey {
    pub doc: u64,
    pub view: View,
    pub pixel: (u32, u32),
}

/// A request for the picture's own color at one window pixel.
pub struct Pick {
    pub key: PickKey,
    pub tree: Arc<usvg::Tree>,
    /// Maps tree coordinates to picture coordinates.
    pub base: Transform,
}

pub struct Renderer {
    jobs: Sender<Job>,
    /// Background work: drawn on its own thread, so it never holds up `jobs`.
    idle_jobs: Sender<Job>,
    picks: Sender<Pick>,
}

impl Renderer {
    pub fn spawn(proxy: EventLoopProxy<AppEvent>) -> std::io::Result<Renderer> {
        let (jobs, rx) = mpsc::channel();
        let idle_proxy = proxy.clone();
        let pick_proxy = proxy.clone();
        std::thread::Builder::new()
            .name("render".into())
            .spawn(move || worker(rx, proxy))?;
        let (idle_jobs, idle_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("render-idle".into())
            .spawn(move || worker(idle_rx, idle_proxy))?;
        let (picks, pick_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("pick".into())
            .spawn(move || pick_worker(pick_rx, pick_proxy))?;
        Ok(Renderer { jobs, idle_jobs, picks })
    }

    /// Works out the picture's own color at one pixel, for the color picker.
    pub fn submit_pick(&self, pick: Pick) {
        if self.picks.send(pick).is_err() {
            eprintln!("pick thread has stopped");
        }
    }

    pub fn submit(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            eprintln!("render thread has stopped");
        }
    }

    /// Draws `job` in the background, next to the renders the user waits for.
    pub fn submit_idle(&self, job: Job) {
        if self.idle_jobs.send(job).is_err() {
            eprintln!("idle render thread has stopped");
        }
    }
}

fn worker(rx: Receiver<Job>, proxy: EventLoopProxy<AppEvent>) {
    while let Ok(mut job) = rx.recv() {
        // Only the newest job matters; older ones are already out of date.
        while let Ok(newer) = rx.try_recv() {
            job = newer;
        }
        let rendered = render(&job);
        if job.stopped() {
            eprintln!("idle render stopped");
            continue;
        }
        let event = match rendered {
            Some(frame) => AppEvent::Rendered(frame),
            None => {
                eprintln!("could not allocate a {}x{} render", job.width, job.height);
                AppEvent::RenderFailed { generation: job.generation }
            }
        };
        if proxy.send_event(event).is_err() {
            break; // The event loop has exited.
        }
    }
}

fn pick_worker(rx: Receiver<Pick>, proxy: EventLoopProxy<AppEvent>) {
    while let Ok(mut pick) = rx.recv() {
        // Only the newest matters: the cursor has moved on from the others.
        while let Ok(newer) = rx.try_recv() {
            pick = newer;
        }
        let rgba = pick_color(&pick);
        if proxy.send_event(AppEvent::Picked { key: pick.key, rgba }).is_err() {
            break; // The event loop has exited.
        }
    }
}

/// The picture's color at the pick's window pixel, with nothing behind it,
/// as premultiplied RGBA. Only the shapes over that pixel are drawn.
pub fn pick_color(pick: &Pick) -> [u8; 4] {
    let mut pixel = [0u8; 4];
    let Some(mut pixmap) = PixmapMut::from_bytes(&mut pixel, 1, 1) else { return [0; 4] };
    let (x, y) = pick.key.pixel;
    let transform = pick.key.view.transform().pre_concat(pick.base).post_translate(-(x as f32), -(y as f32));
    draw_visible(pick.tree.root(), transform, (1.0, 1.0), None, &mut pixmap);
    pixel
}

/// Renders `job`, or returns None when there isn't memory for it.
fn render(job: &Job) -> Option<Frame> {
    let start = Instant::now();
    // One buffer does it all, so a 4K render needs 33 MB and not three times that:
    // the backdrop is painted into it, resvg draws over it, and it becomes the frame.
    let len = job.width as usize * job.height as usize;
    // resvg draws on these pixels as bytes, so their byte count must fit too.
    len.checked_mul(4)?;
    let mut pixels = try_vec(len)?;
    pixels.resize(len, 0);
    let (w, h) = job.picture_size;
    let picture = (job.view.tx, job.view.ty, w * job.view.scale, h * job.view.scale);
    paint_backdrop(&mut pixels, (job.width, job.height), picture, job.backdrop);
    let transform = job.view.transform().pre_concat(job.base);
    let width = job.width as usize;
    if width > 0 {
        // A filter's area is clipped to a box sized from the canvas, so a thin
        // strip could change how it looks. Pictures with filters are drawn whole.
        let strips = if job.tree.filters().is_empty() { strip_count(job.height as usize, job.idle) } else { 1 };
        let rows = (job.height as usize).div_ceil(strips).max(1);
        let queue: Vec<(usize, &mut [u32])> = pixels.chunks_mut(rows * width).enumerate().map(|(i, s)| (i * rows, s)).collect();
        draw_strips(queue, |top, strip| draw_strip(strip, top, job, transform));
    }
    Some(Frame {
        generation: job.generation,
        doc: job.doc,
        view: job.view,
        width: job.width,
        height: job.height,
        backdrop: job.backdrop,
        pixels,
        took: start.elapsed(),
    })
}

/// Draws `tree` with `transform` into a transparent image of `size`, on
/// several threads, for saving or copying. None when there isn't memory for it.
pub fn render_image(tree: &usvg::Tree, transform: Transform, size: (u32, u32)) -> Option<Pixmap> {
    let (width, height) = (size.0 as usize, size.1 as usize);
    let len = width.checked_mul(height)?.checked_mul(4)?;
    let mut data = try_vec(len)?;
    data.resize(len, 0u8);
    if width > 0 {
        // Pictures with filters are drawn whole, as in `render`.
        let strips = if tree.filters().is_empty() { strip_count(height, false) } else { 1 };
        let rows = height.div_ceil(strips).max(1);
        let queue: Vec<(usize, &mut [u8])> = data.chunks_mut(rows * width * 4).enumerate().map(|(i, s)| (i * rows, s)).collect();
        draw_strips(queue, |top, strip| {
            let strip_rows = (strip.len() / (width * 4)) as u32;
            if let Some(mut pixmap) = PixmapMut::from_bytes(strip, size.0, strip_rows) {
                let shifted = transform.post_translate(0.0, -(top as f32));
                draw_visible(tree.root(), shifted, (size.0 as f32, strip_rows as f32), None, &mut pixmap);
            }
        });
    }
    Pixmap::from_vec(data, IntSize::from_wh(size.0, size.1)?)
}

/// How many strips to cut a render of `height` rows into, one per thread.
/// Background work gets half the threads.
fn strip_count(height: usize, idle: bool) -> usize {
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_THREADS);
    if idle {
        threads = (threads / 2).max(1);
    }
    (height / MIN_STRIP_ROWS).clamp(1, threads)
}

/// Draws each strip (its first row, its pixels) with `draw`, on one thread
/// per strip. Strips that a thread couldn't start for are drawn by the ones
/// that did, or by this thread.
fn draw_strips<T: Send>(strips: Vec<(usize, &mut [T])>, draw: impl Fn(usize, &mut [T]) + Sync) {
    let helpers = strips.len() - 1;
    let queue = Mutex::new(strips);
    let work = || {
        loop {
            // A poisoned lock means another strip panicked; stop drawing.
            let Some((top, strip)) = queue.lock().ok().and_then(|mut q| q.pop()) else { return };
            draw(top, strip);
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..helpers {
            if let Err(e) = std::thread::Builder::new().name("render strip".into()).spawn_scoped(scope, work) {
                eprintln!("could not start a render thread: {e}");
                break;
            }
        }
        work();
    });
}

/// Draws the rows of the picture from `top` on into `strip`, which holds
/// whole rows of 0x00RRGGBB pixels.
fn draw_strip(strip: &mut [u32], top: usize, job: &Job, transform: Transform) {
    let width = job.width as usize;
    let rows = strip.len() / width;
    // From 0x00RRGGBB to the RGBA bytes resvg draws on.
    for pixel in strip.iter_mut() {
        let [_, r, g, b] = pixel.to_be_bytes();
        *pixel = u32::from_ne_bytes([r, g, b, 255]);
    }
    {
        // SAFETY: the bytes are the u32s of `strip`, which outlive this borrow.
        // u8 needs no alignment and any byte value is a valid u8.
        let bytes = unsafe { std::slice::from_raw_parts_mut(strip.as_mut_ptr().cast::<u8>(), strip.len() * 4) };
        if let Some(mut pixmap) = PixmapMut::from_bytes(bytes, job.width, rows as u32) {
            let shifted = transform.post_translate(0.0, -(top as f32));
            let stop = job.stop.as_deref();
            draw_visible(job.tree.root(), shifted, (job.width as f32, rows as f32), stop, &mut pixmap);
        }
    }
    // And back. The background is opaque, so premultiplied RGBA is already plain RGB.
    for pixel in strip.iter_mut() {
        let [r, g, b, _] = pixel.to_ne_bytes();
        *pixel = u32::from_be_bytes([0, r, g, b]);
    }
}

/// Draws the children of `group` like `resvg::render`, but skips the ones
/// that lie fully outside the `window` (width, height). resvg draws a blurred
/// or see-through group into a layer as big as the whole group, even where
/// it is off screen, so drawings left outside the page can take seconds.
/// Stops between nodes once `stop` is set.
fn draw_visible(group: &usvg::Group, root: Transform, window: (f32, f32), stop: Option<&AtomicBool>, pixmap: &mut PixmapMut) {
    for node in group.children() {
        if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            return;
        }
        // The bounds include strokes and filter regions. A node with none draws nothing.
        let Some(bbox) = node.abs_layer_bounding_box() else { continue };
        let Some(r) = bbox.transform(root) else { continue };
        if r.right() <= 0.0 || r.bottom() <= 0.0 || r.left() >= window.0 || r.top() >= window.1 {
            continue;
        }
        // A plain group only passes its transform on, so its children can be checked one by one.
        if let usvg::Node::Group(g) = node
            && !g.should_isolate()
        {
            draw_visible(g, root, window, stop, pixmap);
            continue;
        }
        // render_node starts from the node's parent transform and moves the node
        // to its bounds' corner; the pre_translate undoes that move.
        let parent = root.pre_concat(group.abs_transform());
        resvg::render_node(node, parent.pre_translate(bbox.x(), bbox.y()), pixmap);
    }
}

/// An empty vector with room for `len` items, or None when there isn't memory
/// for it. A plain `vec!` would stop the app instead.
fn try_vec<T>(len: usize) -> Option<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).ok()?;
    Some(v)
}

/// Fills `pixels` with the canvas color, and the `picture` rectangle
/// (x, y, width, height in window pixels) with the picture fill.
fn paint_backdrop(pixels: &mut [u32], size: (u32, u32), picture: (f32, f32, f32, f32), backdrop: Backdrop) {
    pixels.fill(backdrop.canvas);
    let (width, height) = (size.0 as usize, size.1 as usize);
    if width == 0 || pixels.len() < width * height {
        return;
    }
    let (x, y, w, h) = picture;
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
        return;
    }
    let clamp = |v: f32, max: usize| v.round().clamp(0.0, max as f32) as usize;
    let (x0, x1) = (clamp(x, width), clamp(x + w, width));
    let (y0, y1) = (clamp(y, height), clamp(y + h, height));
    let origin = (x.round() as i64, y.round() as i64);
    for (row_index, row) in pixels.chunks_exact_mut(width).enumerate().take(y1).skip(y0) {
        let row = &mut row[x0..x1];
        match backdrop.picture {
            Fill::Solid(color) => row.fill(color),
            Fill::Checker { light, dark, cell } => {
                let cell = i64::from(cell.max(1));
                let cy = (row_index as i64 - origin.1).div_euclid(cell);
                for (i, pixel) in row.iter_mut().enumerate() {
                    let cx = ((x0 + i) as i64 - origin.0).div_euclid(cell);
                    *pixel = if (cx + cy) % 2 == 0 { light } else { dark };
                }
            }
        }
    }
}

/// Finds the source pixel that destination pixel `d` samples, when a point
/// drawn at `p` in the source is at `p * k + offset` in the destination.
fn source_index(d: usize, k: f32, offset: f32, len: usize) -> Option<usize> {
    let s = ((d as f32 + 0.5 - offset) / k).floor();
    (s >= 0.0 && s < len as f32).then_some(s as usize)
}

/// The scale and offset that take source pixels (drawn at view `from`) to
/// destination pixels (at view `to`), or None when `from` can't be undone.
fn mapping(from: View, to: View) -> Option<(f32, (f32, f32))> {
    (from.scale > 0.0).then(|| {
        let k = to.scale / from.scale;
        (k, (to.tx - from.tx * k, to.ty - from.ty * k))
    })
}

/// True when `src` (drawn at view `from`) fills all of `dst_size` at view `to`.
pub fn covers(src_size: (u32, u32), from: View, dst_size: (u32, u32), to: View) -> bool {
    let Some((k, offset)) = mapping(from, to) else { return false };
    let (sw, sh) = (src_size.0 as usize, src_size.1 as usize);
    let (dw, dh) = (dst_size.0 as usize, dst_size.1 as usize);
    // Source indexes grow with destination ones, so checking the corners is enough.
    let fills = |len: usize, offset: f32, src_len: usize| {
        len == 0 || (source_index(0, k, offset, src_len).is_some() && source_index(len - 1, k, offset, src_len).is_some())
    };
    fills(dw, offset.0, sw) && fills(dh, offset.1, sh)
}

/// True when `src` (drawn at view `from`) holds all of `dst_size` at view
/// `to` at the same zoom, so cutting it out gives the pixels a render would.
pub fn holds(src_size: (u32, u32), from: View, dst_size: (u32, u32), to: View) -> bool {
    from.scale == to.scale && covers(src_size, from, dst_size, to)
}

/// Draws `src` (rendered at view `from`) into `dst` as it would look at view
/// `to`, using nearest-neighbor sampling. Pixels that `src` doesn't cover get
/// `background`, or are left as they are when it is None.
pub fn blit_preview(
    src: &[u32],
    src_size: (u32, u32),
    from: View,
    dst: &mut [u32],
    dst_size: (u32, u32),
    to: View,
    background: Option<u32>,
) {
    let (sw, sh) = (src_size.0 as usize, src_size.1 as usize);
    let (dw, dh) = (dst_size.0 as usize, dst_size.1 as usize);
    let mapped = mapping(from, to).filter(|_| src.len() >= sw * sh && dst.len() >= dw * dh);
    let Some((k, offset)) = mapped else {
        if let Some(color) = background {
            dst.fill(color);
        }
        return;
    };

    let columns: Vec<Option<usize>> = (0..dw).map(|x| source_index(x, k, offset.0, sw)).collect();
    for (y, row) in dst.chunks_exact_mut(dw).take(dh).enumerate() {
        let Some(sy) = source_index(y, k, offset.1, sh) else {
            if let Some(color) = background {
                row.fill(color);
            }
            continue;
        };
        let src_row = &src[sy * sw..(sy + 1) * sw];
        for (pixel, column) in row.iter_mut().zip(&columns) {
            match (column, background) {
                (Some(sx), _) => *pixel = src_row[*sx],
                (None, Some(color)) => *pixel = color,
                (None, None) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BG: u32 = 0xEEEEEE;

    /// A 4x2 source where each pixel holds its own index.
    fn source() -> Vec<u32> {
        (0..8).collect()
    }

    fn view(scale: f32, tx: f32, ty: f32) -> View {
        View { scale, tx, ty }
    }

    #[test]
    fn same_view_copies() {
        let mut dst = vec![0; 8];
        blit_preview(&source(), (4, 2), view(1.0, 0.0, 0.0), &mut dst, (4, 2), view(1.0, 0.0, 0.0), Some(BG));
        assert_eq!(dst, source());
    }

    #[test]
    fn pan_shifts_and_fills_background() {
        let mut dst = vec![0; 8];
        let from = view(2.0, 10.0, 10.0);
        blit_preview(&source(), (4, 2), from, &mut dst, (4, 2), from.pan(1.0, 1.0), Some(BG));
        assert_eq!(dst, vec![BG, BG, BG, BG, BG, 0, 1, 2]);
    }

    #[test]
    fn zoom_in_2x_repeats_pixels() {
        let mut dst = vec![0; 8];
        blit_preview(&source(), (4, 2), view(1.0, 0.0, 0.0), &mut dst, (4, 2), view(2.0, 0.0, 0.0), Some(BG));
        assert_eq!(dst, vec![0, 0, 1, 1, 0, 0, 1, 1]);
    }

    #[test]
    fn zoom_out_2x_samples_and_fills_background() {
        let mut dst = vec![0; 8];
        blit_preview(&source(), (4, 2), view(1.0, 0.0, 0.0), &mut dst, (4, 2), view(0.5, 0.0, 0.0), Some(BG));
        // Each destination pixel samples the center of a 2x2 source block.
        assert_eq!(dst, vec![5, 7, BG, BG, BG, BG, BG, BG]);
    }

    #[test]
    fn different_window_size() {
        let mut dst = vec![0; 6];
        blit_preview(&source(), (4, 2), view(1.0, 0.0, 0.0), &mut dst, (2, 3), view(1.0, 0.0, 0.0), Some(BG));
        assert_eq!(dst, vec![0, 1, 4, 5, BG, BG]);
    }

    #[test]
    fn backdrop_fills_canvas_and_picture() {
        let backdrop = Backdrop { canvas: 1, picture: Fill::Solid(2) };
        let mut pixels = vec![0; 16];
        paint_backdrop(&mut pixels, (4, 4), (1.0, 1.0, 2.0, 2.0), backdrop);
        assert_eq!(pixels, vec![1, 1, 1, 1, 1, 2, 2, 1, 1, 2, 2, 1, 1, 1, 1, 1]);
    }

    #[test]
    fn checker_lines_up_with_the_picture_and_clips() {
        let backdrop = Backdrop { canvas: 0, picture: Fill::Checker { light: 1, dark: 2, cell: 1 } };
        let mut pixels = vec![9; 9];
        // The picture starts above and left of the window.
        paint_backdrop(&mut pixels, (3, 3), (-1.0, -1.0, 3.0, 3.0), backdrop);
        assert_eq!(pixels, vec![1, 2, 0, 2, 1, 0, 0, 0, 0]);
    }

    #[test]
    fn renders_the_picture_over_its_backdrop() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="1" height="2" fill="red"/></svg>"#;
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap();
        let job = Job {
            generation: 7,
            doc: 1,
            tree: Arc::new(tree),
            base: Transform::identity(),
            picture_size: (2.0, 2.0),
            view: view(1.0, 1.0, 1.0),
            width: 4,
            height: 4,
            backdrop: Backdrop { canvas: 0x111111, picture: Fill::Solid(0xFFFFFF) },
            stop: None,
            idle: false,
        };
        let frame = render(&job).unwrap();
        assert_eq!(frame.generation, 7);
        let (c, r, w) = (0x111111, 0xFF0000, 0xFFFFFF);
        #[rustfmt::skip]
        assert_eq!(frame.pixels, vec![
            c, c, c, c,
            c, r, w, c,
            c, r, w, c,
            c, c, c, c,
        ]);
    }

    #[test]
    fn skipping_off_screen_parts_draws_the_same() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30">
            <filter id="b"><feGaussianBlur stdDeviation="1.5"/></filter>
            <g transform="translate(5 3) scale(1.5)">
                <g opacity="0.6" filter="url(#b)"><rect x="-10" y="2" width="20" height="60" fill="blue"/></g>
                <g transform="rotate(20 10 10)"><circle cx="12" cy="8" r="6" fill="red" stroke="green" stroke-width="2"/></g>
                <g opacity="0.5" filter="url(#b)"><rect x="200" y="5" width="30" height="30"/></g>
            </g>
            <path d="M-50 -50 L-40 -50 L-40 -40 Z"/>
        </svg>"#;
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap();
        let transform = Transform::from_row(1.7, 0.0, 0.0, 1.7, -6.3, 2.2);
        let mut expected = resvg::tiny_skia::Pixmap::new(48, 36).unwrap();
        resvg::render(&tree, transform, &mut expected.as_mut());
        let mut actual = resvg::tiny_skia::Pixmap::new(48, 36).unwrap();
        draw_visible(tree.root(), transform, (48.0, 36.0), None, &mut actual.as_mut());
        // Moving to the bounds' corner and back can round a pixel's edge by one step.
        let worst = expected.data().iter().zip(actual.data()).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(worst <= Some(2), "pixels differ by up to {worst:?}");
        assert!(expected.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn no_background_keeps_uncovered_pixels() {
        let mut dst = vec![9; 8];
        let from = view(2.0, 10.0, 10.0);
        blit_preview(&source(), (4, 2), from, &mut dst, (4, 2), from.pan(1.0, 1.0), None);
        assert_eq!(dst, vec![9, 9, 9, 9, 9, 0, 1, 2]);
    }

    #[test]
    fn covers_only_when_nothing_is_left_uncovered() {
        let v = view(1.0, 0.0, 0.0);
        assert!(covers((4, 2), v, (4, 2), v));
        assert!(covers((4, 2), v, (4, 2), view(2.0, 0.0, 0.0)));
        assert!(!covers((4, 2), v, (4, 2), view(0.5, 0.0, 0.0)));
        assert!(!covers((4, 2), v, (4, 2), v.pan(1.0, 0.0)));
        assert!(!covers((4, 2), v, (2, 3), v));
    }

    #[test]
    fn strips_draw_the_same_as_one_piece() {
        // Shapes, a see-through group, a gradient and a mask, all crossing strip edges.
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="200">
            <linearGradient id="g" x2="0" y2="1"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient>
            <mask id="m"><circle cx="30" cy="100" r="60" fill="white"/></mask>
            <rect x="5" y="5" width="50" height="190" fill="url(#g)" mask="url(#m)"/>
            <g opacity="0.5"><path d="M0 30 L60 170" stroke="green" stroke-width="7"/></g>
            <circle cx="30" cy="64" r="20" fill="none" stroke="black" stroke-width="3"/>
        </svg>"#;
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap();
        assert!(tree.filters().is_empty());
        let (width, height) = (60, 200);
        let job = Job {
            generation: 1,
            doc: 1,
            tree: Arc::new(tree),
            base: Transform::identity(),
            picture_size: (60.0, 200.0),
            view: view(1.0, 0.0, 0.0),
            width,
            height,
            backdrop: Backdrop { canvas: 0xFFFFFF, picture: Fill::Solid(0xFFFFFF) },
            stop: None,
            idle: false,
        };
        let mut expected = resvg::tiny_skia::Pixmap::new(width, height).unwrap();
        expected.fill(resvg::tiny_skia::Color::WHITE);
        resvg::render(&job.tree, Transform::identity(), &mut expected.as_mut());
        let mut pixels = vec![0xFFFFFF; (width * height) as usize];
        let strips: Vec<(usize, &mut [u32])> = pixels.chunks_mut(37 * width as usize).enumerate().map(|(i, s)| (i * 37, s)).collect();
        assert!(strips.len() > 1);
        draw_strips(strips, |top, strip| draw_strip(strip, top, &job, Transform::identity()));
        let diffs: Vec<u8> = expected
            .pixels()
            .iter()
            .zip(&pixels)
            .map(|(e, &p)| {
                let [_, r, g, b] = p.to_be_bytes();
                e.red().abs_diff(r).max(e.green().abs_diff(g)).max(e.blue().abs_diff(b))
            })
            .collect();
        // tiny-skia cuts a curve where it leaves the canvas, which smooths the
        // edge pixels of a shape crossing a strip edge a little differently.
        // Nothing else may change.
        let changed = diffs.iter().filter(|&&d| d > 2).count();
        let worst = diffs.iter().copied().max().unwrap_or(0);
        assert!(changed * 100 <= diffs.len() / 2 && worst <= 48, "{changed} pixels differ, by up to {worst}");
    }

    #[test]
    fn holds_only_at_the_same_zoom() {
        let v = view(1.0, 2.0, 2.0);
        assert!(holds((8, 6), v, (4, 2), v.pan(-2.0, -2.0)));
        assert!(holds((8, 6), v, (4, 2), v.pan(-1.0, 0.0)));
        assert!(!holds((8, 6), v, (4, 2), v.pan(1.0, 0.0)));
        assert!(!holds((8, 6), v, (4, 2), view(2.0, 2.0, 2.0)));
    }

    /// A job drawing `svg` (80 x 60) with shapes reaching past every window edge.
    fn wide_job(svg: &str, view: View, (width, height): (u32, u32), stop: Option<Arc<AtomicBool>>) -> Job {
        Job {
            generation: 1,
            doc: 1,
            tree: Arc::new(usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap()),
            base: Transform::identity(),
            picture_size: (80.0, 60.0),
            view,
            width,
            height,
            backdrop: Backdrop { canvas: 0x222222, picture: Fill::Checker { light: 0xFFFFFF, dark: 0xCCCCCC, cell: 4 } },
            stop,
            idle: true,
        }
    }

    const WIDE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="60">
        <circle cx="40" cy="30" r="38" fill="orange" stroke="black" stroke-width="3"/>
        <g opacity="0.5"><path d="M-10 0 L90 60" stroke="blue" stroke-width="5"/></g>
        <rect x="10" y="10" width="15" height="40" fill="green"/>
    </svg>"#;

    #[test]
    fn a_cut_out_of_a_wider_render_matches_a_window_render() {
        let v = view(1.5, -12.0, -9.0);
        let window = render(&wide_job(WIDE, v, (64, 48), None)).unwrap();
        // A quarter window more on every side, as App draws in the background.
        let wide = render(&wide_job(WIDE, v.pan(16.0, 12.0), (96, 72), None)).unwrap();
        assert!(holds((wide.width, wide.height), wide.view, (64, 48), v));
        let mut cut = vec![0; 64 * 48];
        blit_preview(&wide.pixels, (wide.width, wide.height), wide.view, &mut cut, (64, 48), v, None);
        let diffs: Vec<u8> = cut
            .iter()
            .zip(&window.pixels)
            .map(|(a, b)| a.to_be_bytes().iter().zip(b.to_be_bytes()).map(|(x, y)| x.abs_diff(y)).max().unwrap_or(0))
            .collect();
        // The two are cut into strips at other rows, which smooths a few
        // edge pixels differently, as in `strips_draw_the_same_as_one_piece`.
        let changed = diffs.iter().filter(|&&d| d > 2).count();
        let worst = diffs.iter().copied().max().unwrap_or(0);
        assert!(changed * 100 <= diffs.len() / 2 && worst <= 48, "{changed} pixels differ, by up to {worst}");
    }

    #[test]
    fn a_stopped_job_draws_nothing() {
        let v = view(1.0, 0.0, 0.0);
        let job = wide_job(WIDE, v, (80, 60), Some(Arc::new(AtomicBool::new(true))));
        assert!(job.stopped());
        let empty = r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="60"/>"#;
        let backdrop_only = render(&wide_job(empty, v, (80, 60), None)).unwrap();
        assert_eq!(render(&job).unwrap().pixels, backdrop_only.pixels);
    }

    #[test]
    fn short_buffers_fill_background() {
        let mut dst = vec![0; 8];
        blit_preview(&[1, 2], (4, 2), view(1.0, 0.0, 0.0), &mut dst, (4, 2), view(1.0, 0.0, 0.0), Some(BG));
        assert_eq!(dst, vec![BG; 8]);
    }

    #[test]
    fn export_image_matches_resvg_and_stays_transparent() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="300">
            <circle cx="25" cy="150" r="20" fill="#3A7D44" fill-opacity="0.5"/>
            <rect y="10" width="50" height="40" fill="orange"/>
        </svg>"##;
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap();
        let transform = Transform::from_scale(2.0, 2.0);
        let image = render_image(&tree, transform, (100, 600)).unwrap();
        let mut expected = Pixmap::new(100, 600).unwrap();
        resvg::render(&tree, transform, &mut expected.as_mut());
        let worst = image.data().iter().zip(expected.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 1, "{worst}");
        // Nothing is drawn behind the picture.
        assert_eq!(image.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(render_image(&tree, transform, (0, 0)).map(|i| i.width()), None);
    }

    #[test]
    fn pick_reads_the_pictures_own_color() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
            <rect width="10" height="10" fill="#FF0000"/>
            <rect x="10" width="10" height="10" fill="#0000FF" fill-opacity="0.5"/>
        </svg>"##;
        let tree = Arc::new(usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap());
        let pick = |pixel| {
            let key = PickKey { doc: 1, view: view(2.0, 100.0, 50.0), pixel };
            pick_color(&Pick { key, tree: tree.clone(), base: Transform::identity() })
        };
        // At 2x from (100, 50), the red square covers window pixels 100..120.
        assert_eq!(pick((105, 55)), [255, 0, 0, 255]);
        // Half see-through blue, premultiplied.
        let [r, g, b, a] = pick((130, 60));
        assert_eq!((r, g), (0, 0));
        assert!(a.abs_diff(128) <= 1 && b == a, "{b} {a}");
        // Outside the picture nothing is drawn.
        assert_eq!(pick((10, 10)), [0, 0, 0, 0]);
    }
}

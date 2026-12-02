//! App state and window event handling.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Fullscreen, Window, WindowId};

use crate::AppEvent;
use crate::color;
use crate::export::{self, ExportArea, Outcome, Picture, SCALES};
use crate::icon::IconImages;
use crate::loader::{self, Document, Source};
use crate::platform::Editor;
use crate::platform::trash::{self, TrashError};
use crate::render::{self, Backdrop, Frame, Job, Pick, PickKey, Renderer};
use crate::text::TextRenderer;
use crate::settings::{self, Monitor, Settings, WindowPlace};
use crate::ui::{
    self, Background, Banner, Button, Canvas, EditScene, ExportControl, ExportScene, Hit, Info, MenuRow, MenuScene, PickerScene, Scene,
    Theme, Ui,
};
use crate::watch::{self, FileWatcher};
use crate::view::{self, Limits, View};

const APP_NAME: &str = "PeregrineView";
/// The window's inner size the first time, in logical pixels.
const DEFAULT_SIZE: (u32, u32) = (1024, 768);
/// The confirm button of the question before Delete.
const DELETE_LABEL: &str = "Delete";
/// Space around the picture in fit mode, in logical pixels.
const FIT_MARGIN: f64 = 16.0;
/// Editors often write a file in several steps; wait this long after the
/// last change before reloading.
const RELOAD_DELAY: Duration = Duration::from_millis(200);
/// How long input must stop before the sharp render starts.
const SETTLE_DELAY: Duration = Duration::from_millis(100);
/// The longest side of the overview, in pixels. Bigger only costs memory,
/// since the overview only fills the edges for a moment.
const OVERVIEW_SIDE: f32 = 1024.0;
/// Zoom per mouse wheel notch.
const WHEEL_ZOOM: f32 = 1.2;
/// Zoom per `+` or `-` key press.
const KEY_ZOOM: f32 = 1.25;
/// How far the arrow keys move the view, in logical pixels.
const ARROW_STEP: f64 = 60.0;
/// How much of the picture always stays in the window, in logical pixels.
const MIN_VISIBLE: f64 = 64.0;
/// Two clicks closer than this in time and distance make a double-click.
const DOUBLE_CLICK_TIME: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_DISTANCE: f32 = 4.0;
/// How long the cursor rests on a button before its tooltip shows.
const TOOLTIP_DELAY: Duration = Duration::from_millis(500);

struct Gfx {
    window: Rc<Window>,
    surface: Surface<Rc<Window>, Rc<Window>>,
}

pub struct App {
    started: Instant,
    gfx: Option<Gfx>,
    renderer: Renderer,
    proxy: EventLoopProxy<AppEvent>,
    /// Counts started loads, so a slower, older load can't replace a newer one.
    load_id: u64,
    /// True when the load with `load_id` reloads the open file, which keeps the view.
    load_is_reload: bool,
    /// True when the load with `load_id` replaces a file that was just
    /// deleted. If it fails, the deleted picture leaves the screen.
    load_after_delete: bool,
    /// True when the load with `load_id` turns effects on or off. The
    /// document it replaces is kept as `prepared`, to turn them back at once.
    load_is_toggle: bool,
    /// After a reload, frames of the old version can still be shown as a
    /// preview until the new one is drawn.
    reload_of: Option<u64>,
    /// When to reload the open file after it changed on disk.
    reload_at: Option<Instant>,
    watcher: Option<FileWatcher>,
    watched: Option<PathBuf>,
    /// Where Next and Previous count from: the last file opened or tried.
    nav_path: Option<PathBuf>,
    /// True while the loader is picking the next or previous file.
    nav_resolving: bool,
    /// Next (+1) and Previous (-1) presses made while picking, done after it.
    nav_queued: i32,
    /// True when the folder of `nav_path` has other SVGs to go to, which
    /// shows the Previous and Next buttons.
    nav_others: bool,
    /// When to check the folder again, after SVGs in it came or went.
    folder_check_at: Option<Instant>,
    exit_requested: bool,
    /// The app icon, kept until the window exists if it is ready first.
    icons: Option<IconImages>,
    text: Option<TextRenderer>,
    ui: Ui,
    banner: Option<Banner>,
    theme: Theme,
    background: Background,
    canvas: Canvas,
    /// The toolbar or empty-screen button under the cursor.
    hovered: Option<Button>,
    /// The button the left mouse button went down on, until it comes up.
    pressed: Option<Button>,
    /// True while a file is dragged over the window.
    file_hovering: bool,
    /// When the hovered button's tooltip shows, if the cursor stays on it.
    tooltip_at: Option<Instant>,
    /// The button whose tooltip shows.
    tooltip: Option<Button>,
    /// True while the cursor is over the UI: a button, a panel or the open menu.
    over_ui: bool,
    /// True while the cursor is inside the window.
    cursor_in: bool,
    /// True while the color picker is on.
    picker: bool,
    /// The pixel the pick thread was last asked about.
    pick_wanted: Option<PickKey>,
    /// The picture's own color at a pixel, as straight RGBA: the last answer from the pick thread.
    pick_exact: Option<(PickKey, [u8; 4])>,
    /// The color on screen under the cursor, read at the last present.
    pick_screen: Option<u32>,
    /// Kept open, since on Linux what is put on the clipboard lasts only as long as this.
    clipboard: Option<arboard::Clipboard>,
    /// True while the Save PNG and Copy panel is open.
    export_open: bool,
    /// The area and size picked in it, remembered in the settings.
    export_area: ExportArea,
    export_scale: u32,
    /// The export panel's control under the cursor.
    export_hover: Option<ExportControl>,
    /// True from starting a save or copy until it is done, so only one runs.
    exporting: bool,
    cursor_icon: CursorIcon,
    /// True from opening a file until its load finishes.
    loading: bool,
    dialog_open: bool,
    /// The app the "Open in" button opens files in: the last one picked from its menu.
    editor: Option<Editor>,
    /// The apps that can open files with the extension `.0` (".svg"), once listed.
    editors: Option<(String, Vec<Editor>)>,
    /// True while the app menu under the "Open in" button is open.
    menu_open: bool,
    /// The menu row under the cursor, or picked with the arrow keys.
    menu_highlight: Option<usize>,
    /// The thread that lists apps and opens files in them, started when first needed.
    #[cfg(windows)]
    shell: Option<crate::platform::windows::Shell>,
    doc: Option<Document>,
    /// Whether the open picture's filters (blur, shadow and the like) are
    /// drawn. Off for every newly opened file until the user turns them on,
    /// since they can take seconds to draw.
    effects: bool,
    /// Identifies the open document, so renders of another one can be dropped.
    doc_id: u64,
    /// The last id handed out by `new_doc_id`.
    doc_counter: u64,
    /// The open file parsed with its effects the other way, kept ready in
    /// the background so turning them on or off is instant.
    prepared: Option<Prepared>,
    /// Counts prepare loads, so one for an older document is dropped.
    prepare_id: u64,
    /// True once a prepare load was started for the open document.
    prepare_tried: bool,
    /// The background render on its way.
    idle_in_flight: Option<Idle>,
    /// A background render there wasn't memory for, so it isn't tried again.
    idle_failed: Option<Target>,
    /// The last sharp render. While the view moves it is shown scaled and shifted.
    frame: Option<Frame>,
    /// A small copy of the last render of the whole picture at the fit view.
    /// It fills the edges that `frame` doesn't reach, as when zooming out.
    overview: Option<Frame>,
    /// A small render of the whole drawing, for SVGs that draw outside their
    /// page. It fills what even `overview` doesn't reach, so zooming out
    /// never shows empty canvas where there is something to draw.
    whole: Option<Frame>,
    /// Counts submitted render jobs.
    generation: u64,
    /// The newest job sent to the render thread, until its result arrives.
    in_flight: Option<(u64, Target)>,
    /// When to ask for a sharp render, once input has stopped.
    settle_at: Option<Instant>,
    view: View,
    /// While true, the picture refits whenever the window changes size.
    fit_mode: bool,
    first_frame_shown: bool,
    /// Last known inner size, in physical pixels.
    viewport: PhysicalSize<u32>,
    scale_factor: f64,
    cursor: (f32, f32),
    modifiers: ModifiersState,
    /// Cursor position at the last drag step, while a drag is in progress.
    drag_from: Option<(f32, f32)>,
    last_click: Option<(Instant, (f32, f32))>,
    /// Where the window is, or goes back to from maximized or full screen.
    /// Saved when the app closes, so the window opens there next time.
    place: Option<WindowPlace>,
    /// True when the window moved or changed size since `place` was noted.
    place_changed: bool,
}

impl App {
    pub fn new(
        started: Instant,
        renderer: Renderer,
        proxy: EventLoopProxy<AppEvent>,
        path: Option<PathBuf>,
    ) -> Self {
        let settings = settings::load();
        let mut app = Self {
            started,
            gfx: None,
            renderer,
            proxy,
            load_id: 0,
            load_is_reload: false,
            load_after_delete: false,
            load_is_toggle: false,
            reload_of: None,
            reload_at: None,
            watcher: None,
            watched: None,
            nav_path: None,
            nav_resolving: false,
            nav_queued: 0,
            nav_others: false,
            folder_check_at: None,
            exit_requested: false,
            icons: None,
            text: None,
            ui: Ui::default(),
            banner: None,
            theme: Theme::Light,
            background: settings.background,
            canvas: settings.canvas,
            hovered: None,
            pressed: None,
            file_hovering: false,
            tooltip_at: None,
            tooltip: None,
            over_ui: false,
            cursor_in: false,
            picker: false,
            pick_wanted: None,
            pick_exact: None,
            pick_screen: None,
            clipboard: None,
            export_open: false,
            export_area: settings.export_area,
            export_scale: settings.export_scale,
            export_hover: None,
            exporting: false,
            cursor_icon: CursorIcon::Default,
            loading: false,
            dialog_open: false,
            editor: settings.editor.clone(),
            editors: None,
            menu_open: false,
            menu_highlight: None,
            #[cfg(windows)]
            shell: None,
            doc: None,
            effects: false,
            doc_id: 0,
            doc_counter: 0,
            prepared: None,
            prepare_id: 0,
            prepare_tried: false,
            idle_in_flight: None,
            idle_failed: None,
            frame: None,
            overview: None,
            whole: None,
            generation: 0,
            in_flight: None,
            settle_at: None,
            view: View::default(),
            fit_mode: true,
            first_frame_shown: false,
            viewport: PhysicalSize::new(0, 0),
            scale_factor: 1.0,
            cursor: (0.0, 0.0),
            modifiers: ModifiersState::empty(),
            drag_from: None,
            last_click: None,
            place: settings.window,
            place_changed: false,
        };
        if let Some(path) = path {
            app.open(Source::File(path));
        }
        app
    }

    fn open(&mut self, source: Source) {
        self.start_load(source, false, false);
    }

    fn start_load(&mut self, source: Source, reload: bool, effects: bool) {
        // Absolute paths keep the folder for Next, Previous and the watcher.
        let source = match source {
            Source::File(path) => Source::File(std::path::absolute(&path).unwrap_or(path)),
            source => source,
        };
        self.load_id += 1;
        self.load_is_reload = reload;
        self.load_after_delete = false;
        self.load_is_toggle = false;
        self.nav_resolving = false;
        self.nav_queued = 0;
        self.loading = true;
        loader::spawn_load(self.load_id, source, effects, self.proxy.clone());
    }

    /// Loads the open file again, keeping the zoom and position.
    fn reload(&mut self) {
        self.reload_at = None;
        if let Some(path) = self.doc.as_ref().and_then(|doc| doc.path.clone()) {
            self.start_load(Source::File(path), true, self.effects);
        }
    }

    /// Turns the open picture's effects on or off, keeping the zoom and
    /// position. Uses the version prepared in the background when it is
    /// ready, and parses the file again otherwise.
    fn toggle_effects(&mut self) {
        let Some(doc) = self.doc.as_ref().filter(|doc| doc.has_effects) else { return };
        let source = match (&doc.path, &doc.pasted) {
            (Some(path), _) => Source::File(path.clone()),
            (None, Some(text)) => Source::Text(text.clone()),
            (None, None) => return,
        };
        self.effects = !self.effects;
        let effects = self.effects;
        if !self.loading
            && let Some(prepared) = self.prepared.take_if(|p| p.doc.effects == effects)
        {
            self.swap_in(prepared);
            return;
        }
        self.reload_at = None;
        self.start_load(source, true, effects);
        self.load_is_toggle = true;
        self.request_redraw();
    }

    /// Shows the prepared document in place of the open one, which becomes
    /// the prepared one in turn.
    fn swap_in(&mut self, prepared: Prepared) {
        eprintln!("effects {}: using the prepared picture", if prepared.doc.effects { "on" } else { "off" });
        self.stop_idle();
        let old_id = self.doc_id;
        let old_doc = self.doc.replace(prepared.doc);
        self.doc_id = prepared.id;
        let target = self.target();
        let old_frame = match prepared.frame.filter(|f| frame_holds(f, &target)) {
            Some(ready) => {
                self.reload_of = None;
                self.frame.replace(ready).filter(|f| f.doc == old_id)
            }
            // Not drawn for this view yet: the old picture stays as the preview until it is.
            None => {
                self.reload_of = Some(old_id);
                None
            }
        };
        self.prepared = old_doc.map(|doc| Prepared { doc, id: old_id, frame: old_frame });
        self.settle_at = Some(Instant::now());
        self.request_redraw();
    }

    /// A new id for a document.
    fn new_doc_id(&mut self) -> u64 {
        self.doc_counter += 1;
        self.doc_counter
    }

    /// Drops the prepared document and stops the background work on the
    /// open one, which is about to change.
    fn forget_prepared(&mut self) {
        self.prepared = None;
        self.prepare_id += 1;
        self.prepare_tried = false;
        self.idle_failed = None;
        self.stop_idle();
    }

    /// Stops the background render, if one is on its way.
    fn stop_idle(&mut self) {
        if let Some(idle) = self.idle_in_flight.take() {
            idle.stop.store(true, Ordering::Relaxed);
        }
    }

    fn on_prepared(&mut self, result: Result<Document, loader::LoadError>) {
        let Ok(doc) = result else { return };
        if self.doc.as_ref().is_some_and(|open| open.effects != doc.effects) {
            eprintln!("prepared {} with effects {}", doc.name, if doc.effects { "on" } else { "off" });
            let id = self.new_doc_id();
            self.prepared = Some(Prepared { doc, id, frame: None });
            self.schedule_background();
        }
    }

    /// Starts the next piece of background work, once the picture on screen
    /// is sharp and nothing else is drawing: first the open file is parsed
    /// with its effects the other way, then the whole drawing is drawn small,
    /// then the area around the window, then the prepared picture. One
    /// render at a time, so the worker's "newest job wins" never drops one.
    fn schedule_background(&mut self) {
        if self.settle_at.is_some() || self.in_flight.is_some() || self.idle_in_flight.is_some() || self.loading {
            return;
        }
        let target = self.target();
        let Some(doc) = &self.doc else { return };
        if !self.frame.as_ref().is_some_and(|f| frame_holds(f, &target)) {
            return;
        }
        if doc.has_effects && self.prepared.is_none() && !self.prepare_tried {
            let source = match (&doc.path, &doc.pasted) {
                (Some(path), _) => Some(Source::File(path.clone())),
                (None, Some(text)) => Some(Source::Text(text.clone())),
                (None, None) => None,
            };
            if let Some(source) = source {
                self.prepare_tried = true;
                loader::spawn_prepare(self.prepare_id, source, !doc.effects, self.proxy.clone());
            }
        }

        // The whole drawing, small, so zooming out shows what lies outside the page at once.
        if let Some(bounds) = doc.bounds {
            let has_whole = self.whole.as_ref().is_some_and(|f| f.doc == self.doc_id && f.backdrop == target.backdrop);
            let (whole_view, whole_size) = view::cover(bounds, OVERVIEW_SIDE);
            let whole = Target { view: whole_view, size: whole_size, ..target };
            if !has_whole && self.idle_failed != Some(whole) {
                let job = job_for(doc, whole, 0);
                self.submit_idle(job, whole, IdleKind::Whole);
                return;
            }
        }

        // A quarter window more on every side, so moving a little stays sharp.
        let (w, h) = target.size;
        let (mx, my) = (w / 4, h / 4);
        let around = Target {
            view: target.view.pan(mx as f32, my as f32),
            size: (w + 2 * mx, h + 2 * my),
            ..target
        };
        let has_around = self.frame.as_ref().is_some_and(|f| frame_holds(f, &around));
        if !has_around && self.idle_failed != Some(around) {
            let job = job_for(doc, around, 0);
            self.submit_idle(job, around, IdleKind::Around);
            return;
        }

        // Also drawn wider, so moving a little doesn't make it out of date.
        if let Some(prepared) = &self.prepared {
            let has_it = prepared.frame.as_ref().is_some_and(|f| frame_holds(f, &Target { doc: prepared.id, ..target }));
            let wanted = Target { doc: prepared.id, ..around };
            if !has_it && self.idle_failed != Some(wanted) {
                let job = job_for(&prepared.doc, wanted, 0);
                self.submit_idle(job, wanted, IdleKind::Prepared);
            }
        }
    }

    fn submit_idle(&mut self, mut job: Job, target: Target, kind: IdleKind) {
        self.generation += 1;
        let stop = Arc::new(AtomicBool::new(false));
        job.generation = self.generation;
        job.stop = Some(stop.clone());
        job.idle = true;
        self.idle_in_flight = Some(Idle { generation: self.generation, target, kind, stop });
        self.renderer.submit_idle(job);
    }

    fn on_idle_rendered(&mut self, frame: Frame, kind: IdleKind) {
        eprintln!("idle render {}x{}: {:?}", frame.width, frame.height, frame.took);
        match kind {
            // The wider picture replaces the window-sized one, if the view
            // is still inside it.
            IdleKind::Around if frame.doc == self.doc_id && frame_holds(&frame, &self.target()) => {
                self.frame = Some(frame);
                self.request_redraw();
            }
            IdleKind::Whole if frame.doc == self.doc_id => self.whole = Some(frame),
            IdleKind::Prepared => {
                if let Some(prepared) = self.prepared.as_mut().filter(|p| p.id == frame.doc) {
                    prepared.frame = Some(frame);
                }
            }
            _ => {}
        }
        self.schedule_background();
    }

    /// True when `rough`, a small picture for filling edges, may stand in
    /// for the open picture: it is of the open document, the one before a
    /// reload, or its prepared twin with effects the other way (close enough
    /// for a moment), in the current colors.
    fn can_fill_with(&self, rough: &Frame, backdrop: Backdrop) -> bool {
        let doc_ok = rough.doc == self.doc_id
            || Some(rough.doc) == self.reload_of
            || self.prepared.as_ref().is_some_and(|p| p.id == rough.doc);
        doc_ok && rough.backdrop == backdrop
    }

    /// Opens the next or previous SVG in the folder.
    fn go(&mut self, forward: bool) {
        // Until the loader has picked a file, count presses instead of
        // starting again from the same place.
        if self.nav_resolving {
            self.nav_queued += if forward { 1 } else { -1 };
            return;
        }
        if let Some(from) = self.nav_path.clone() {
            self.open(Source::Neighbor { from, forward });
            self.nav_resolving = true;
        }
    }

    fn on_resolved(&mut self, path: PathBuf) {
        self.nav_path = Some(path);
        self.nav_resolving = false;
        if self.nav_queued != 0 {
            let forward = self.nav_queued > 0;
            let queued = self.nav_queued - self.nav_queued.signum();
            self.go(forward);
            self.nav_queued = queued;
        }
    }

    /// Checks on a thread whether the folder of `nav_path` has other SVGs.
    /// The answer comes back as `AppEvent::FolderChecked`.
    fn check_folder(&mut self) {
        self.folder_check_at = None;
        let Some(path) = self.nav_path.clone() else { return };
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("folder-check".into()).spawn(move || {
            let others = crate::nav::has_others(&path);
            let _ = proxy.send_event(AppEvent::FolderChecked { path, others });
        });
        if let Err(e) = spawned {
            eprintln!("could not start folder check thread: {e}");
        }
    }

    /// Puts the app icon on the title bar and the taskbar button.
    fn apply_icons(&mut self) {
        let (Some(gfx), Some(icons)) = (&self.gfx, &self.icons) else { return };
        gfx.window.set_window_icon(icons.small.to_icon());
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowExtWindows;
            gfx.window.set_taskbar_icon(icons.large.to_icon());
        }
        self.icons = None;
    }

    fn toggle_fullscreen(&mut self) {
        if let Some(gfx) = &self.gfx {
            let fullscreen = gfx.window.fullscreen().is_none().then_some(Fullscreen::Borderless(None));
            gfx.window.set_fullscreen(fullscreen);
        }
    }

    fn leave_fullscreen(&mut self) {
        if let Some(gfx) = &self.gfx
            && gfx.window.fullscreen().is_some()
        {
            gfx.window.set_fullscreen(None);
        }
    }

    fn on_loaded(&mut self, path: Option<PathBuf>, result: Result<Document, loader::LoadError>) {
        let after_delete = std::mem::take(&mut self.load_after_delete);
        let toggled = std::mem::take(&mut self.load_is_toggle);
        self.loading = false;
        self.nav_resolving = false;
        self.nav_queued = 0;
        if let Some(path) = path {
            // Another folder: hide Previous and Next until it has been checked.
            if self.nav_path.as_ref().and_then(|p| p.parent()) != path.parent() {
                self.nav_others = false;
            }
            self.nav_path = Some(path);
            self.check_folder();
        }
        let doc = match result {
            Ok(doc) => doc,
            // The previous picture stays on screen, unless it was deleted.
            Err(e) => {
                self.effects = self.doc.as_ref().is_some_and(|doc| doc.effects);
                if after_delete {
                    self.close_doc();
                }
                // The folder being empty now is no surprise after a delete.
                if !(after_delete && matches!(e, loader::LoadError::NoOtherFiles)) {
                    self.show_error(e.to_string());
                }
                return;
            }
        };
        if let Some(gfx) = &self.gfx {
            gfx.window.set_title(&format!("{} – {APP_NAME}", doc.name));
        }
        // A good file clears any error about the one before.
        self.banner = None;

        let old_id = self.doc_id;
        self.effects = doc.effects;
        let old_doc = self.doc.replace(doc);
        self.doc_id = self.new_doc_id();
        self.forget_prepared();
        // After turning effects on or off, the version before is kept to turn them back.
        if toggled
            && let Some(old) = old_doc.filter(|old| old.effects != self.effects)
        {
            self.prepared = Some(Prepared { doc: old, id: old_id, frame: None });
        }
        self.watch_doc();
        if self.editable_path().is_none() {
            self.close_menu();
        } else if self.current_editors().is_none() {
            // List the apps now, so the menu opens with them.
            self.list_editors();
        }
        if self.load_is_reload {
            // Keep the zoom and position, and show the old picture until the new one is drawn.
            self.reload_of = Some(old_id);
            if self.fit_mode {
                self.refit();
            } else {
                self.settle_at = Some(Instant::now());
                self.request_redraw();
            }
        } else {
            self.reload_of = None;
            self.frame = None;
            self.overview = None;
            self.whole = None;
            self.refit();
        }
    }

    /// Watches the open file for changes, unless it is watched already.
    fn watch_doc(&mut self) {
        let path = self.doc.as_ref().and_then(|doc| doc.path.clone());
        if path != self.watched {
            self.watched = path;
            self.watcher = None;
            self.watcher = self.watched.as_ref().and_then(|path| watch::watch(path, self.proxy.clone()));
        }
    }

    /// Takes the picture off the screen and shows the empty screen.
    fn close_doc(&mut self) {
        self.doc = None;
        // Renders of the closed picture still on the way are dropped.
        self.doc_id = self.new_doc_id();
        self.forget_prepared();
        self.frame = None;
        self.overview = None;
        self.whole = None;
        self.reload_of = None;
        self.reload_at = None;
        self.watch_doc();
        self.close_menu();
        if let Some(gfx) = &self.gfx {
            gfx.window.set_title(APP_NAME);
        }
        self.request_redraw();
    }

    fn show_error(&mut self, message: String) {
        eprintln!("error: {message}");
        self.banner = Some(Banner::new(message));
        self.request_redraw();
    }

    /// Shows that something worked, like "Copied #3A7D44".
    fn show_notice(&mut self, message: String) {
        self.banner = Some(Banner::notice(message));
        self.request_redraw();
    }

    /// The clipboard, opened the first time it is needed.
    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(e) => eprintln!("clipboard: {e}"),
            }
        }
        self.clipboard.as_mut()
    }

    fn toggle_picker(&mut self) {
        self.picker = !self.picker && self.doc.is_some();
        self.pick_wanted = None;
        self.pick_exact = None;
        self.pick_screen = None;
        self.update_hover();
        self.request_pick();
        self.request_redraw();
    }

    /// Whether the color picker reads the color under the cursor now: it is
    /// on, and the cursor rests over the picture, not the UI.
    fn picking(&self) -> bool {
        self.picker && self.doc.is_some() && self.cursor_in && !self.over_ui && self.drag_from.is_none()
    }

    /// The window pixel under the cursor.
    fn cursor_pixel(&self) -> Option<(u32, u32)> {
        let (x, y) = self.cursor;
        let inside = x >= 0.0 && y >= 0.0 && x < self.viewport.width as f32 && y < self.viewport.height as f32;
        inside.then_some((x as u32, y as u32))
    }

    /// What the pick thread is asked for the pixel under the cursor.
    fn pick_here(&self) -> Option<Pick> {
        let (doc, pixel) = (self.doc.as_ref()?, self.cursor_pixel()?);
        let key = PickKey { doc: self.doc_id, view: self.view, pixel };
        Some(Pick { key, tree: doc.tree.clone(), base: doc.base })
    }

    /// Asks the pick thread for the picture's own color under the cursor,
    /// unless it was asked already.
    fn request_pick(&mut self) {
        if !self.picking() {
            return;
        }
        let Some(pick) = self.pick_here() else { return };
        if self.pick_wanted != Some(pick.key) {
            self.pick_wanted = Some(pick.key);
            self.renderer.submit_pick(pick);
        }
    }

    fn on_picked(&mut self, key: PickKey, rgba: [u8; 4]) {
        if self.pick_wanted == Some(key) {
            self.pick_exact = Some((key, color::unpremultiply(rgba)));
            self.request_redraw();
        }
    }

    /// What an export needs to know about the open picture.
    fn export_picture(&self) -> Option<Picture> {
        let doc = self.doc.as_ref()?;
        Some(Picture {
            size: doc.size,
            base: doc.base,
            bounds: doc.bounds,
            view: self.view,
            viewport: (self.viewport.width, self.viewport.height),
        })
    }

    fn export_scene(&self) -> Option<ExportScene> {
        if !self.export_open {
            return None;
        }
        let picture = self.export_picture()?;
        let plans = SCALES.map(|scale| export::plan(self.export_area, scale, &picture));
        let picked = SCALES.iter().position(|&s| s == self.export_scale).and_then(|i| plans[i]);
        Some(ExportScene {
            area: self.export_area,
            scale: self.export_scale,
            areas_enabled: ExportArea::ALL.map(|area| export::offers(area, &picture)),
            sizes: plans.map(|plan| plan.map(|plan| plan.size)),
            shrunk: picked.is_some_and(|plan| plan.shrunk),
            hovered: self.export_hover,
        })
    }

    fn toggle_export(&mut self) {
        if self.export_open {
            self.close_export();
        } else if self.doc.is_some() {
            self.close_menu();
            // The remembered area may not suit this picture.
            if let Some(picture) = self.export_picture()
                && !export::offers(self.export_area, &picture)
            {
                self.export_area = ExportArea::Page;
            }
            self.export_open = true;
            self.update_hover();
            self.request_redraw();
        }
    }

    fn close_export(&mut self) {
        if self.export_open {
            self.export_open = false;
            self.export_hover = None;
            self.update_hover();
            self.request_redraw();
        }
    }

    /// Does what a click on an export panel control asks.
    fn on_export_control(&mut self, control: ExportControl) {
        match control {
            ExportControl::Area(area) => self.export_area = area,
            ExportControl::Scale(scale) => self.export_scale = scale,
            ExportControl::Copy => {
                self.close_export();
                self.copy_picture();
            }
            ExportControl::Save => {
                self.close_export();
                self.save_png();
            }
        }
        if matches!(control, ExportControl::Area(_) | ExportControl::Scale(_)) {
            self.save_settings();
            self.update_hover();
            self.request_redraw();
        }
    }

    /// The area and size to export with: the ones picked, or for a picture
    /// they don't suit, the page and the largest size that fits.
    fn export_plan(&self) -> Option<(export::Plan, u32)> {
        let picture = self.export_picture()?;
        let area = if export::offers(self.export_area, &picture) { self.export_area } else { ExportArea::Page };
        let fits = |scale: u32| export::plan(area, scale, &picture).map(|plan| (plan, scale));
        fits(self.export_scale).or_else(|| SCALES.into_iter().rev().filter(|&s| s < self.export_scale).find_map(fits))
    }

    /// Whether a save or copy can start now. Says why not when it can't.
    fn can_export(&mut self) -> bool {
        if self.exporting {
            self.show_notice("Still working on the last picture.".into());
            return false;
        }
        self.doc.is_some()
    }

    /// Asks where to save, then saves the picture as a PNG in the background.
    fn save_png(&mut self) {
        if !self.can_export() {
            return;
        }
        let Some((plan, scale)) = self.export_plan() else {
            self.show_error("This picture is too big to save at this size.".into());
            return;
        };
        let (Some(gfx), Some(doc)) = (&self.gfx, &self.doc) else { return };
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save PNG")
            .add_filter("PNG image", &["png"])
            .set_file_name(export::file_name(&doc.name, scale))
            .set_parent(&*gfx.window);
        if let Some(folder) = doc.path.as_ref().and_then(|p| p.parent()) {
            dialog = dialog.set_directory(folder);
        }
        match export::spawn_save(doc.tree.clone(), plan, dialog, self.proxy.clone()) {
            Ok(()) => self.exporting = true,
            Err(e) => {
                eprintln!("could not start export thread: {e}");
                self.show_error("The picture couldn't be saved.".into());
            }
        }
    }

    /// Draws the picture in the background, then puts it on the clipboard.
    fn copy_picture(&mut self) {
        if !self.can_export() {
            return;
        }
        let Some((plan, _)) = self.export_plan() else {
            self.show_error("This picture is too big to copy at this size.".into());
            return;
        };
        let Some(doc) = &self.doc else { return };
        match export::spawn_copy(doc.tree.clone(), plan, self.proxy.clone()) {
            Ok(()) => self.exporting = true,
            Err(e) => {
                eprintln!("could not start export thread: {e}");
                self.show_error("The picture couldn't be copied.".into());
            }
        }
    }

    fn on_exported(&mut self, outcome: Outcome) {
        if !matches!(outcome, Outcome::Working(_)) {
            self.exporting = false;
        }
        match outcome {
            Outcome::Working(message) => self.show_notice(message),
            Outcome::Saved(name) => self.show_notice(format!("Saved {name}")),
            Outcome::Copy { png, image } => {
                let (w, h) = (image.width(), image.height());
                match crate::platform::clipboard::copy_image(png, &image, self.hwnd()) {
                    Ok(()) => self.show_notice(format!("Copied the picture ({w} × {h})")),
                    Err(e) => self.show_error(e.to_string()),
                }
            }
            Outcome::Cancelled => {}
            Outcome::Failed(message) => self.show_error(message),
        }
    }

    /// Puts the picture's own color under the cursor on the clipboard.
    fn copy_color(&mut self) {
        let Some(pick) = self.pick_here() else { return };
        let rgba = match self.pick_exact {
            Some((key, rgba)) if key == pick.key => rgba,
            // Not worked out yet: the click came before the pick thread's answer.
            _ => color::unpremultiply(render::pick_color(&pick)),
        };
        if rgba[3] == 0 {
            self.show_notice("Nothing is drawn here, so no color was copied.".into());
            return;
        }
        let hex = color::clipboard_text(rgba);
        let copied = self.clipboard().map(|clipboard| clipboard.set_text(hex.clone()));
        match copied {
            Some(Ok(())) => self.show_notice(format!("Copied {hex}")),
            Some(Err(e)) => {
                eprintln!("clipboard: {e}");
                self.show_error("The color couldn't be copied.".into());
            }
            None => self.show_error("The color couldn't be copied.".into()),
        }
    }

    fn backdrop(&self) -> Backdrop {
        // The empty screen keeps the theme's color, so its text stays readable.
        let canvas = if self.doc.is_some() { self.canvas } else { Canvas::Theme };
        ui::backdrop(self.theme, self.background, canvas, self.scale_factor as f32)
    }

    /// The colors changed: redraw the picture right away.
    fn style_changed(&mut self) {
        self.settle_at = Some(Instant::now());
        self.request_redraw();
    }

    fn cycle_background(&mut self) {
        self.background = self.background.next();
        self.save_settings();
        self.style_changed();
    }

    fn cycle_canvas(&mut self) {
        self.canvas = self.canvas.next();
        self.save_settings();
        self.style_changed();
    }

    fn settings(&self) -> Settings {
        Settings {
            background: self.background,
            canvas: self.canvas,
            editor: self.editor.clone(),
            window: self.place,
            export_area: self.export_area,
            export_scale: self.export_scale,
        }
    }

    fn save_settings(&self) {
        settings::save(self.settings());
    }

    /// Where to open the window: where it was last time, if that is still on a screen.
    fn start_place(&self, event_loop: &ActiveEventLoop) -> Option<WindowPlace> {
        let mut place = self.place?;
        let monitors: Vec<Monitor> = event_loop
            .available_monitors()
            .map(|m| Monitor {
                position: (m.position().x, m.position().y),
                size: (m.size().width, m.size().height),
                scale: m.scale_factor(),
            })
            .collect();
        // A bad settings file can hold any size; no window is bigger than every screen.
        place.size = place.size_on(&monitors);
        if !place.is_on_screen(&monitors) {
            eprintln!("the window's last place is off screen, so the system places it");
            place.position = None;
            if let Some(primary) = event_loop.primary_monitor() {
                let screen = primary.size().to_logical::<u32>(primary.scale_factor());
                place.size = (place.size.0.min(screen.width), place.size.1.min(screen.height));
            }
        }
        Some(place)
    }

    /// Notes where the window is, to open there next time. A maximized
    /// window keeps the place it goes back to; a minimized or full screen
    /// one changes nothing.
    fn remember_place(&mut self) {
        let Some(gfx) = &self.gfx else { return };
        let window = &gfx.window;
        if window.fullscreen().is_some() || window.is_minimized() == Some(true) {
            return;
        }
        if window.is_maximized() {
            let normal = WindowPlace { position: None, size: DEFAULT_SIZE, maximized: false };
            self.place = Some(WindowPlace { maximized: true, ..self.place.unwrap_or(normal) });
            return;
        }
        let size = window.inner_size().to_logical::<u32>(window.scale_factor());
        if size.width == 0 || size.height == 0 {
            return;
        }
        let position = window.outer_position().ok().map(|p| (p.x, p.y));
        self.place = Some(WindowPlace { position, size: (size.width, size.height), maximized: false });
    }

    fn set_theme(&mut self, theme: winit::window::Theme) {
        let theme = match theme {
            winit::window::Theme::Light => Theme::Light,
            winit::window::Theme::Dark => Theme::Dark,
        };
        if theme != self.theme {
            self.theme = theme;
            self.style_changed();
        }
    }

    /// What the UI shows right now.
    fn scene(&self) -> Scene {
        Scene {
            window: (self.viewport.width, self.viewport.height),
            scale: self.scale_factor as f32,
            theme: self.theme,
            info: self.doc.as_ref().map(|doc| Info {
                name: doc.name.clone(),
                size: doc.size,
                file_size: doc.file_size,
            }),
            show_empty: !self.loading,
            zoom_percent: self.view.scale / self.actual_size_scale() * 100.0,
            background: self.background,
            canvas: self.canvas,
            effects: self.doc.as_ref().filter(|doc| doc.has_effects).map(|_| self.effects),
            nav_enabled: self.nav_path.is_some() && self.nav_others,
            delete_enabled: self.deletable_path().is_some(),
            edit: self.edit_scene(),
            menu: self.menu_scene(),
            hovered: self.hovered,
            pressed: self.pressed,
            file_hovering: self.file_hovering,
            tooltip: self.tooltip.filter(|&b| self.hovered == Some(b) && !self.menu_open),
            picker_on: self.picker,
            picker: self.picking().then(|| PickerScene {
                cursor: self.cursor,
                exact: self.pick_exact.filter(|(key, _)| key.doc == self.doc_id).map(|(_, rgba)| rgba),
                screen: self.pick_screen,
            }),
            export: self.export_scene(),
        }
    }

    fn activate(&mut self, button: Button) {
        let center = self.center();
        match button {
            Button::Open => self.open_dialog(),
            Button::Edit => self.edit(),
            Button::EditMenu => self.toggle_menu(),
            Button::Previous | Button::SidePrevious => self.go(false),
            Button::Next | Button::SideNext => self.go(true),
            Button::ZoomOut => self.zoom_at(1.0 / KEY_ZOOM, center),
            Button::Zoom => self.toggle_actual_size(),
            Button::ZoomIn => self.zoom_at(KEY_ZOOM, center),
            Button::Fit => self.refit(),
            Button::Background => self.cycle_background(),
            Button::Canvas => self.cycle_canvas(),
            Button::Effects => self.toggle_effects(),
            Button::Picker => self.toggle_picker(),
            Button::Export => self.toggle_export(),
            Button::Delete => self.ask_delete(),
        }
    }

    fn set_cursor_icon(&mut self, icon: CursorIcon) {
        if icon != self.cursor_icon {
            self.cursor_icon = icon;
            if let Some(gfx) = &self.gfx {
                gfx.window.set_cursor(icon);
            }
        }
    }

    /// Updates the hovered button and the cursor shape for the cursor position.
    fn update_hover(&mut self) {
        let hit = if self.drag_from.is_some() { None } else { ui::hit(&self.scene(), self.cursor) };
        let hovered = match hit {
            Some(Hit::Button(button)) => Some(button),
            _ => None,
        };
        if hovered != self.hovered {
            self.hovered = hovered;
            self.tooltip = None;
            self.tooltip_at = hovered.map(|_| Instant::now() + TOOLTIP_DELAY);
            self.request_redraw();
        }
        if let Some(Hit::MenuItem(row)) = hit
            && self.menu_highlight != Some(row)
        {
            self.menu_highlight = Some(row);
            self.request_redraw();
        }
        let export_hover = match hit {
            Some(Hit::Export(control)) => Some(control),
            _ => None,
        };
        if export_hover != self.export_hover {
            self.export_hover = export_hover;
            self.request_redraw();
        }
        self.over_ui = hit.is_some();
        let icon = if self.drag_from.is_some() {
            CursorIcon::Grabbing
        } else if hovered.is_some() || matches!(hit, Some(Hit::MenuItem(_) | Hit::Export(_))) {
            CursorIcon::Pointer
        } else if self.picking() {
            CursorIcon::Crosshair
        } else {
            CursorIcon::Default
        };
        self.set_cursor_icon(icon);
    }

    fn open_dialog(&mut self) {
        let Some(gfx) = &self.gfx else { return };
        if self.dialog_open {
            return;
        }
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open SVG")
            .add_filter("SVG images", &["svg", "svgz"])
            .add_filter("All files", &["*"])
            .set_parent(&*gfx.window);
        if let Some(folder) = self.doc.as_ref().and_then(|d| d.path.as_ref()?.parent()) {
            dialog = dialog.set_directory(folder);
        }
        // The dialog blocks its thread until it closes, so it gets its own.
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("open-dialog".into())
            .spawn(move || {
                let _ = proxy.send_event(AppEvent::DialogClosed(dialog.pick_file()));
            });
        match spawned {
            Ok(_) => self.dialog_open = true,
            Err(e) => eprintln!("could not start dialog thread: {e}"),
        }
    }

    /// The open file, when the "Open in" button can open it in another app.
    /// Pasted SVG code has no file, and so far only Windows lists the apps.
    fn editable_path(&self) -> Option<&PathBuf> {
        if !cfg!(windows) {
            return None;
        }
        self.doc.as_ref()?.path.as_ref()
    }

    /// The extension the app list is for, like ".svg".
    fn edit_ext(&self) -> Option<String> {
        let ext = self.editable_path()?.extension();
        Some(ext.map_or(".svg".into(), |ext| format!(".{}", ext.to_string_lossy().to_lowercase())))
    }

    /// The apps that can open the open file, once they are listed.
    fn current_editors(&self) -> Option<&[Editor]> {
        let ext = self.edit_ext()?;
        self.editors.as_ref().filter(|(listed, _)| *listed == ext).map(|(_, list)| list.as_slice())
    }

    /// The app menu's rows, and what each one does.
    fn menu_rows(&self) -> Vec<(MenuRow, MenuAction)> {
        let row = |label: &str, enabled| MenuRow { label: label.to_owned(), enabled };
        let mut rows: Vec<(MenuRow, MenuAction)> = match self.current_editors() {
            Some(list) => list.iter().enumerate().map(|(i, e)| (row(&e.name, true), MenuAction::Editor(i))).collect(),
            None => vec![(row("Looking for apps…", false), MenuAction::None)],
        };
        rows.push((row("Other app…", true), MenuAction::OtherApp));
        rows
    }

    fn edit_scene(&self) -> Option<EditScene> {
        let text = self.text.as_ref()?;
        self.editable_path()?;
        let label = match &self.editor {
            Some(editor) => format!("Open in {}", editor.name),
            None => "Open with…".to_owned(),
        };
        Some(EditScene { label_size: ui::measure(text, &label), label })
    }

    fn menu_scene(&self) -> Option<MenuScene> {
        if !self.menu_open {
            return None;
        }
        let text = self.text.as_ref()?;
        self.editable_path()?;
        let rows = self.menu_rows();
        let editors = self.current_editors().unwrap_or_default();
        let checked = rows.iter().position(|(_, action)| match action {
            MenuAction::Editor(i) => self.editor.as_ref().is_some_and(|e| e.id == editors[*i].id),
            _ => false,
        });
        let text_width = rows.iter().map(|(row, _)| ui::measure(text, &row.label).0).fold(0.0, f32::max);
        let rows = rows.into_iter().map(|(row, _)| row).collect();
        Some(MenuScene { rows, checked, highlighted: self.menu_highlight, text_width })
    }

    /// The menu row to start on: the default app, or else the first one.
    fn first_highlight(&self) -> Option<usize> {
        let menu = self.menu_scene()?;
        menu.checked.or_else(|| menu.rows.iter().position(|row| row.enabled))
    }

    #[cfg(windows)]
    fn shell(&mut self) -> Option<&crate::platform::windows::Shell> {
        if self.shell.is_none() {
            match crate::platform::windows::Shell::spawn(self.proxy.clone()) {
                Ok(shell) => self.shell = Some(shell),
                Err(e) => eprintln!("could not start shell thread: {e}"),
            }
        }
        self.shell.as_ref()
    }

    /// Asks for the apps that can open the open file.
    fn list_editors(&mut self) {
        #[cfg(windows)]
        if let Some(ext) = self.edit_ext()
            && let Some(shell) = self.shell()
        {
            shell.list(ext);
        }
    }

    fn open_in(&mut self, editor: Editor) {
        #[cfg(windows)]
        if let Some(path) = self.editable_path().cloned()
            && let Some(shell) = self.shell()
        {
            shell.open(editor, path);
        }
        #[cfg(not(windows))]
        let _ = editor;
    }

    /// The main part of the "Open in" button: opens the file in the default
    /// app, or shows the menu to pick one.
    fn edit(&mut self) {
        if self.editable_path().is_none() {
            return;
        }
        match self.editor.clone() {
            Some(editor) => self.open_in(editor),
            None => self.open_menu(),
        }
    }

    fn open_menu(&mut self) {
        if self.menu_open || self.editable_path().is_none() {
            return;
        }
        self.close_export();
        self.menu_open = true;
        self.menu_highlight = self.first_highlight();
        // List again each time, so newly installed apps show up.
        self.list_editors();
        self.update_hover();
        self.request_redraw();
    }

    fn close_menu(&mut self) {
        if self.menu_open {
            self.menu_open = false;
            self.menu_highlight = None;
            self.update_hover();
            self.request_redraw();
        }
    }

    fn toggle_menu(&mut self) {
        if self.menu_open { self.close_menu() } else { self.open_menu() }
    }

    /// Does what app menu row `index` says. A picked app becomes the default.
    fn pick(&mut self, index: usize) {
        let action = self.menu_rows().get(index).map(|&(_, action)| action);
        self.close_menu();
        match action {
            Some(MenuAction::Editor(i)) => {
                if let Some(editor) = self.current_editors().and_then(|list| list.get(i)).cloned() {
                    self.editor = Some(editor.clone());
                    self.save_settings();
                    self.open_in(editor);
                }
            }
            Some(MenuAction::OtherApp) => self.open_with(),
            _ => {}
        }
    }

    /// Moves the menu highlight to the next row down or up that can be picked.
    fn move_highlight(&mut self, down: bool) {
        let rows = self.menu_rows();
        let enabled: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].0.enabled).collect();
        let count = enabled.len();
        if count == 0 {
            return;
        }
        let at = self.menu_highlight.and_then(|h| enabled.iter().position(|&i| i == h));
        let next = match (at, down) {
            (Some(p), true) => enabled[(p + 1) % count],
            (Some(p), false) => enabled[(p + count - 1) % count],
            (None, true) => enabled[0],
            (None, false) => enabled[count - 1],
        };
        self.menu_highlight = Some(next);
        self.request_redraw();
    }

    /// Shows Windows' own chooser, to open the file once in any other app.
    fn open_with(&mut self) {
        #[cfg(windows)]
        {
            let Some(path) = self.editable_path().cloned() else { return };
            if self.gfx.is_none() || self.dialog_open {
                return;
            }
            match crate::platform::windows::spawn_open_with(self.hwnd(), path, self.proxy.clone()) {
                Ok(()) => self.dialog_open = true,
                Err(e) => eprintln!("could not start open-with thread: {e}"),
            }
        }
    }

    /// The window's handle on Windows, for system dialogs to show over. 0 elsewhere.
    fn hwnd(&self) -> isize {
        #[cfg(windows)]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

            if let Some(gfx) = &self.gfx
                && let Ok(RawWindowHandle::Win32(handle)) = gfx.window.window_handle().map(|h| h.as_raw())
            {
                return handle.hwnd.get();
            }
        }
        0
    }

    /// The open file, when Delete can move it to the trash. Pasted SVG code
    /// has no file, and a file just deleted stays on screen until the next one loads.
    fn deletable_path(&self) -> Option<&PathBuf> {
        if self.load_after_delete {
            return None;
        }
        self.doc.as_ref()?.path.as_ref()
    }

    /// Asks whether to move the open file to the trash. The answer comes
    /// back as `AppEvent::DeleteAnswered`.
    fn ask_delete(&mut self) {
        let Some(gfx) = &self.gfx else { return };
        let Some(path) = self.deletable_path().cloned() else { return };
        if self.dialog_open {
            return;
        }
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let dialog = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Delete file")
            .set_description(format!("Move “{name}” to the {}?", trash::TRASH_NAME))
            // Windows shows OK and Cancel instead.
            .set_buttons(rfd::MessageButtons::OkCancelCustom(DELETE_LABEL.into(), "Cancel".into()))
            .set_parent(&*gfx.window);
        // The dialog blocks its thread until it closes, so it gets its own.
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("delete-dialog".into()).spawn(move || {
            let confirmed = match dialog.show() {
                rfd::MessageDialogResult::Ok => true,
                rfd::MessageDialogResult::Custom(label) => label == DELETE_LABEL,
                _ => false,
            };
            let _ = proxy.send_event(AppEvent::DeleteAnswered { path, confirmed });
        });
        match spawned {
            Ok(_) => self.dialog_open = true,
            Err(e) => eprintln!("could not start delete dialog thread: {e}"),
        }
    }

    /// Moves `path` to the trash, after the user said yes.
    fn trash(&mut self, path: PathBuf) {
        // Stop watching first, or the deletion would look like a change to reload.
        if self.watched.as_ref() == Some(&path) {
            self.watcher = None;
            self.watched = None;
            self.reload_at = None;
        }
        // The dialog stays marked open until it is done, so Delete can't start twice.
        match trash::spawn(path, self.hwnd(), self.proxy.clone()) {
            Ok(()) => self.dialog_open = true,
            Err(e) => {
                eprintln!("could not start trash thread: {e}");
                self.dialog_open = false;
                self.watch_doc();
                self.show_error(format!("This file can't be moved to the {}.", trash::TRASH_NAME));
            }
        }
    }

    fn on_trashed(&mut self, path: PathBuf, result: Result<(), TrashError>) {
        self.dialog_open = false;
        match result {
            Ok(()) => {
                eprintln!("moved {} to the {}", path.display(), trash::TRASH_NAME);
                let is_open = self.doc.as_ref().is_some_and(|doc| doc.path.as_ref() == Some(&path));
                if is_open {
                    // Show the next SVG in the folder, as Next would.
                    self.nav_path = Some(path);
                    self.nav_resolving = false;
                    self.go(true);
                    self.load_after_delete = true;
                    self.request_redraw();
                }
            }
            Err(e) => {
                self.watch_doc();
                if e == TrashError::Failed {
                    self.show_error(format!("This file can't be moved to the {}.", trash::TRASH_NAME));
                }
            }
        }
    }

    /// Opens a copied file, a copied path, or copied SVG code.
    fn paste(&mut self) {
        let mut clipboard = match arboard::Clipboard::new() {
            Ok(clipboard) => clipboard,
            Err(e) => {
                eprintln!("clipboard: {e}");
                self.show_error("The clipboard can't be read.".into());
                return;
            }
        };
        if let Some(path) = clipboard.get().file_list().ok().and_then(|files| files.into_iter().next()) {
            self.open(Source::File(path));
            return;
        }
        if let Ok(text) = clipboard.get_text() {
            if text.contains("<svg") {
                self.open(Source::Text(text));
                return;
            }
            let path = PathBuf::from(text.trim().trim_matches('"'));
            if path.is_file() {
                self.open(Source::File(path));
                return;
            }
        }
        self.show_error("The clipboard has no SVG.".into());
    }

    fn request_redraw(&self) {
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }

    /// Shows a preview now and schedules a sharp render for when input stops.
    fn view_changed(&mut self) {
        // With no picture of this document yet there is nothing to preview,
        // so render right away.
        let has_frame = self.frame.as_ref().is_some_and(|f| f.doc == self.doc_id);
        let delay = if has_frame { SETTLE_DELAY } else { Duration::ZERO };
        self.settle_at = Some(Instant::now() + delay);
        self.request_pick();
        self.request_redraw();
    }

    fn content_size(&self) -> Option<(f32, f32)> {
        self.doc.as_ref().map(|doc| doc.size)
    }

    fn center(&self) -> (f32, f32) {
        (self.viewport.width as f32 / 2.0, self.viewport.height as f32 / 2.0)
    }

    fn fit_view(&self) -> Option<View> {
        let margin = (FIT_MARGIN * self.scale_factor) as f32;
        let viewport = (self.viewport.width as f32, self.viewport.height as f32);
        Some(view::fit(self.content_size()?, viewport, margin))
    }

    fn limits(&self) -> Option<Limits> {
        let fit = self.fit_view()?;
        Some(view::limits(self.content_size()?, fit.scale, self.scale_factor as f32))
    }

    fn refit(&mut self) {
        if let Some(fit) = self.fit_view() {
            self.view = fit;
            self.fit_mode = true;
            self.view_changed();
        }
    }

    /// Keeps part of the picture in the window, however far it was moved.
    /// It goes by everything the SVG draws, not just the page, so parts
    /// drawn outside the page can still be moved into view.
    fn keep_visible(&self, view: View) -> View {
        let Some(doc) = &self.doc else { return view };
        let area = doc.bounds.unwrap_or((0.0, 0.0, doc.size.0, doc.size.1));
        let viewport = (self.viewport.width as f32, self.viewport.height as f32);
        view.keep_visible(area, viewport, (MIN_VISIBLE * self.scale_factor) as f32)
    }

    /// Applies a zoom or move chosen by the user, which leaves fit mode.
    fn change_view(&mut self, change: impl FnOnce(View, Limits) -> View) {
        let Some(limits) = self.limits() else { return };
        let view = self.keep_visible(change(self.view, limits));
        if view != self.view {
            self.view = view;
            self.fit_mode = false;
            self.view_changed();
        }
    }

    fn zoom_at(&mut self, factor: f32, anchor: (f32, f32)) {
        self.change_view(|v, l| v.zoom_at(factor, anchor, l));
    }

    fn pan(&mut self, dx: f32, dy: f32) {
        self.change_view(|v, _| v.pan(dx, dy));
    }

    /// 100% means one SVG unit per logical pixel.
    fn actual_size_scale(&self) -> f32 {
        self.scale_factor as f32
    }

    /// Switches between 100% and fit.
    fn toggle_actual_size(&mut self) {
        let actual = self.actual_size_scale();
        if !self.fit_mode && (self.view.scale - actual).abs() <= actual * 1e-3 {
            self.refit();
        } else {
            let center = self.center();
            self.change_view(|v, l| v.zoom_to(actual, center, l));
        }
    }

    fn on_resized(&mut self, size: PhysicalSize<u32>) {
        let old = self.viewport;
        self.viewport = size;
        if self.fit_mode {
            self.refit();
        } else {
            // Keep the same part of the picture in the middle of the window.
            let dx = (size.width as f32 - old.width as f32) / 2.0;
            let dy = (size.height as f32 - old.height as f32) / 2.0;
            self.view = self.keep_visible(self.view.pan(dx, dy));
            self.view_changed();
        }
    }

    fn on_scale_factor_changed(&mut self, scale_factor: f64) {
        let ratio = (scale_factor / self.scale_factor) as f32;
        self.scale_factor = scale_factor;
        if !self.fit_mode {
            // Keep the same zoom percentage. Bypass the limits, which depend
            // on the new window size that arrives with the next Resized.
            let center = self.center();
            let wide = Limits { min: 0.0, max: f32::INFINITY };
            self.view = self.view.zoom_at(ratio, center, wide);
            self.view_changed();
        }
    }

    fn on_wheel(&mut self, delta: MouseScrollDelta) {
        let zoom_modifier = self.modifiers.control_key() || self.modifiers.super_key();
        match delta {
            // A mouse wheel. On Windows, trackpads also arrive as LineDelta.
            MouseScrollDelta::LineDelta(_, y) => {
                self.zoom_at(WHEEL_ZOOM.powf(y), self.cursor);
            }
            // A trackpad: scroll moves the picture, Ctrl/Cmd + scroll zooms.
            MouseScrollDelta::PixelDelta(PhysicalPosition { x, y }) => {
                if zoom_modifier {
                    self.zoom_at((y as f32 * 0.005).exp(), self.cursor);
                } else {
                    self.pan(x as f32, y as f32);
                }
            }
        }
    }

    /// Hides the tooltip until the cursor moves onto another button.
    fn hide_tooltip(&mut self) {
        self.tooltip_at = None;
        if self.tooltip.take().is_some() {
            self.request_redraw();
        }
    }

    fn on_mouse_button(&mut self, state: ElementState, button: MouseButton) {
        // Presses on the UI never reach the picture.
        let pressed = state == ElementState::Pressed;
        if pressed {
            self.hide_tooltip();
        }
        if pressed && matches!(button, MouseButton::Left | MouseButton::Middle) {
            match ui::hit(&self.scene(), self.cursor) {
                Some(Hit::Button(hit)) if button == MouseButton::Left => {
                    self.pressed = Some(hit);
                    self.request_redraw();
                    return;
                }
                Some(Hit::MenuItem(row)) if button == MouseButton::Left => {
                    self.pick(row);
                    return;
                }
                Some(Hit::Export(control)) if button == MouseButton::Left => {
                    self.on_export_control(control);
                    return;
                }
                // A click outside the open menu or panel only closes it.
                Some(Hit::Dismiss) => {
                    self.close_menu();
                    self.close_export();
                    return;
                }
                Some(_) => return,
                None => {}
            }
        }
        if !pressed && button == MouseButton::Left
            && let Some(button) = self.pressed.take()
        {
            self.request_redraw();
            // A click counts when the button is released over the same button.
            if ui::hit(&self.scene(), self.cursor) == Some(Hit::Button(button)) {
                self.activate(button);
            }
            return;
        }
        match (button, state) {
            // With the picker on, a click on the picture copies its color.
            (MouseButton::Left, ElementState::Pressed) if self.picker && self.doc.is_some() => {
                self.copy_color();
                return;
            }
            (MouseButton::Left, ElementState::Pressed) => {
                let now = Instant::now();
                let is_double = self.last_click.is_some_and(|(time, pos)| {
                    now.duration_since(time) <= DOUBLE_CLICK_TIME
                        && (pos.0 - self.cursor.0).hypot(pos.1 - self.cursor.1)
                            <= DOUBLE_CLICK_DISTANCE
                });
                if is_double {
                    self.last_click = None;
                    let factor = if self.modifiers.shift_key() { 0.5 } else { 2.0 };
                    self.zoom_at(factor, self.cursor);
                } else {
                    self.last_click = Some((now, self.cursor));
                }
                self.drag_from = Some(self.cursor);
            }
            (MouseButton::Middle, ElementState::Pressed) => self.drag_from = Some(self.cursor),
            (MouseButton::Left | MouseButton::Middle, ElementState::Released) => {
                self.drag_from = None;
            }
            _ => {}
        }
        self.update_hover();
    }

    fn on_cursor_moved(&mut self, position: PhysicalPosition<f64>) {
        self.cursor = (position.x as f32, position.y as f32);
        self.cursor_in = true;
        if let Some(from) = self.drag_from {
            self.drag_from = Some(self.cursor);
            self.pan(self.cursor.0 - from.0, self.cursor.1 - from.1);
        }
        self.update_hover();
        if self.picker {
            // The picker's label follows the cursor.
            self.request_pick();
            self.request_redraw();
        }
    }

    fn on_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        self.hide_tooltip();
        // The open export panel takes Escape and Enter.
        if self.export_open {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.close_export();
                    return;
                }
                Key::Named(NamedKey::Enter) => {
                    self.close_export();
                    self.save_png();
                    return;
                }
                _ => {}
            }
        }
        // The open menu takes the keys it uses first.
        if self.menu_open {
            match &event.logical_key {
                Key::Named(NamedKey::ArrowDown) => {
                    self.move_highlight(true);
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    self.move_highlight(false);
                    return;
                }
                Key::Named(NamedKey::Enter) => {
                    if let Some(row) = self.menu_highlight {
                        self.pick(row);
                    }
                    return;
                }
                Key::Named(NamedKey::Escape) => {
                    self.close_menu();
                    return;
                }
                _ => {}
            }
        }
        let m = self.modifiers;
        // Cmd on macOS, Ctrl elsewhere.
        let primary = if cfg!(target_os = "macos") { m.super_key() } else { m.control_key() };
        let center = self.center();
        if primary {
            // Cmd+Delete moves files to the Trash in Finder too.
            if cfg!(target_os = "macos") && event.logical_key == Key::Named(NamedKey::Backspace) {
                if !event.repeat {
                    self.ask_delete();
                }
                return;
            }
            if let Key::Character(c) = event.key_without_modifiers() {
                let once = !event.repeat;
                match c.to_lowercase().as_str() {
                    "o" if once => self.open_dialog(),
                    "v" if once => self.paste(),
                    "s" if once => self.toggle_export(),
                    "c" if once => self.copy_picture(),
                    "w" | "q" if once => self.exit_requested = true,
                    // Browsers and most viewers zoom with Ctrl/Cmd and these keys.
                    "+" | "=" => self.zoom_at(KEY_ZOOM, center),
                    "-" => self.zoom_at(1.0 / KEY_ZOOM, center),
                    "0" if once => self.refit(),
                    // Ctrl+Cmd+F is the usual full-screen shortcut on macOS.
                    "f" if once && cfg!(target_os = "macos") && m.control_key() => {
                        self.toggle_fullscreen();
                    }
                    _ => {}
                }
            }
            return;
        }
        if m.control_key() || m.alt_key() || m.super_key() {
            return;
        }
        let step = (ARROW_STEP * self.scale_factor) as f32;
        match &event.logical_key {
            Key::Character(c) => match c.as_str() {
                "+" | "=" => self.zoom_at(KEY_ZOOM, center),
                "-" => self.zoom_at(1.0 / KEY_ZOOM, center),
                "0" | "f" | "F" => self.refit(),
                "1" => self.toggle_actual_size(),
                "b" | "B" if m.shift_key() => self.cycle_canvas(),
                "b" | "B" => self.cycle_background(),
                "r" | "R" => self.reload(),
                "x" | "X" if !event.repeat => self.toggle_effects(),
                "i" | "I" if !event.repeat => self.toggle_picker(),
                "e" | "E" if !event.repeat && m.shift_key() => self.toggle_menu(),
                "e" | "E" if !event.repeat => self.edit(),
                _ => {}
            },
            // The arrows move the view, so the picture moves the other way.
            Key::Named(NamedKey::ArrowLeft) => self.pan(step, 0.0),
            Key::Named(NamedKey::ArrowRight) => self.pan(-step, 0.0),
            Key::Named(NamedKey::ArrowUp) => self.pan(0.0, step),
            Key::Named(NamedKey::ArrowDown) => self.pan(0.0, -step),
            Key::Named(NamedKey::PageDown | NamedKey::Space) => self.go(true),
            Key::Named(NamedKey::PageUp | NamedKey::Backspace) => self.go(false),
            Key::Named(NamedKey::F11) => self.toggle_fullscreen(),
            Key::Named(NamedKey::Escape) if self.picker => self.toggle_picker(),
            Key::Named(NamedKey::Escape) => self.leave_fullscreen(),
            Key::Named(NamedKey::Delete) if !event.repeat => self.ask_delete(),
            _ => {}
        }
    }

    /// What a sharp render of the current state would be drawn for.
    fn target(&self) -> Target {
        Target {
            doc: self.doc_id,
            view: self.view,
            size: (self.viewport.width, self.viewport.height),
            backdrop: self.backdrop(),
        }
    }

    /// Starts a sharp render of the visible area, unless one is already
    /// on screen or on the way.
    fn request_sharp(&mut self) {
        let Some(doc) = &self.doc else { return };
        let target = self.target();
        if target.size.0 == 0 || target.size.1 == 0 {
            return;
        }
        let shown = self.frame.as_ref().is_some_and(|f| frame_holds(f, &target));
        let coming = self.in_flight.is_some_and(|(_, t)| t == target);
        if shown || coming {
            return;
        }
        let job = job_for(doc, target, self.generation + 1);
        // The user waits for this one; background work for the old view can go.
        self.stop_idle();
        self.generation += 1;
        self.in_flight = Some((self.generation, target));
        self.renderer.submit(job);
    }

    fn on_rendered(&mut self, frame: Frame) {
        if let Some(idle) = self.idle_in_flight.take_if(|idle| idle.generation == frame.generation) {
            self.on_idle_rendered(frame, idle.kind);
            return;
        }
        let latest = self.in_flight.is_some_and(|(generation, _)| generation == frame.generation);
        if !latest {
            eprintln!("render dropped: a newer job replaced it");
            return;
        }
        self.in_flight = None;
        eprintln!("render {}x{}: {:?}", frame.width, frame.height, frame.took);

        let current = frame_holds(&frame, &self.target());
        // A render for an old view is dropped, unless there is nothing better
        // to preview from, as when the user moves before the first picture.
        let nothing_better = self.frame.as_ref().is_none_or(|f| f.doc != self.doc_id);
        if frame.doc == self.doc_id && (current || nothing_better) {
            if current && Some(frame.view) == self.fit_view() {
                self.overview = Some(overview_of(&frame));
            }
            self.frame = Some(frame);
            self.request_redraw();
        } else {
            eprintln!("render dropped: the view changed while it was drawn");
        }
        if !current && self.settle_at.is_none() {
            self.settle_at = Some(Instant::now());
        }
        self.schedule_background();
    }

    fn on_render_failed(&mut self, generation: u64) {
        if let Some(idle) = self.idle_in_flight.take_if(|idle| idle.generation == generation) {
            eprintln!("no memory for a background render");
            self.idle_failed = Some(idle.target);
            self.schedule_background();
            return;
        }
        if self.in_flight.is_some_and(|(newest, _)| newest == generation) {
            // Clear it, so the same view can be asked for again.
            self.in_flight = None;
            self.show_error("This SVG is too large to draw at this zoom.".into());
        }
    }

    fn redraw(&mut self) {
        let target = self.target();
        let mut scene = self.scene();
        let pick_pixel = if scene.picker.is_some() { self.cursor_pixel() } else { None };
        // Rough pictures for where the frame doesn't reach: the whole drawing,
        // then the sharper fit view over it.
        let rough = [&self.whole, &self.overview].map(|r| r.as_ref().filter(|r| self.can_fill_with(r, target.backdrop)));
        let Some(gfx) = &mut self.gfx else { return };
        let size = (self.viewport.width, self.viewport.height);
        let (Some(w), Some(h)) = (NonZeroU32::new(size.0), NonZeroU32::new(size.1)) else {
            return; // Minimized.
        };

        let start = Instant::now();
        if let Err(e) = gfx.surface.resize(w, h) {
            eprintln!("surface resize failed: {e}");
            return;
        }
        let mut buffer = match gfx.surface.buffer_mut() {
            Ok(buffer) => buffer,
            Err(e) => {
                eprintln!("could not get window buffer: {e}");
                return;
            }
        };
        let canvas = target.backdrop.canvas;
        let sharp = match &self.frame {
            Some(f) if frame_holds(f, &target) => {
                if f.view == target.view && (f.width, f.height) == size && f.pixels.len() == buffer.len() {
                    buffer.copy_from_slice(&f.pixels);
                } else {
                    // A picture drawn wider than the window: cut the window out of it.
                    render::blit_preview(&f.pixels, (f.width, f.height), f.view, &mut buffer, size, self.view, Some(canvas));
                }
                true
            }
            Some(f) if f.doc == self.doc_id || Some(f.doc) == self.reload_of => {
                let from = (f.width, f.height);
                let mut background = Some(canvas);
                // Where the frame doesn't reach, rough pictures beat the plain canvas.
                if !render::covers(from, f.view, size, self.view) {
                    for r in rough.into_iter().flatten() {
                        render::blit_preview(&r.pixels, (r.width, r.height), r.view, &mut buffer, size, self.view, background);
                        background = None;
                    }
                }
                render::blit_preview(&f.pixels, from, f.view, &mut buffer, size, self.view, background);
                false
            }
            _ => {
                buffer.fill(canvas);
                false
            }
        };
        // The picker's screen color: the picture as shown, before the UI goes over it.
        let screen = pick_pixel.and_then(|(x, y)| buffer.get(y as usize * size.0 as usize + x as usize).copied());
        self.pick_screen = screen;
        if let Some(picker) = &mut scene.picker {
            picker.screen = screen;
        }
        if let Some(text) = &self.text {
            self.ui.draw(text, &scene, &mut buffer);
            if let Some(banner) = &mut self.banner {
                banner.draw(text, &mut buffer, size, scene.scale, scene.theme);
            }
        }
        gfx.window.pre_present_notify();
        if let Err(e) = buffer.present() {
            eprintln!("present failed: {e}");
            return;
        }

        let zoom = self.view.scale / self.actual_size_scale() * 100.0;
        let kind = if sharp { "sharp" } else { "preview" };
        eprintln!("present {kind} {w}x{h} at {zoom:.0}%: {:?}", start.elapsed());
        if sharp && !self.first_frame_shown {
            self.first_frame_shown = true;
            eprintln!("first picture {:?} after start", self.started.elapsed());
        }
    }
}

/// A render job drawing `doc` for `target`.
fn job_for(doc: &Document, target: Target, generation: u64) -> Job {
    Job {
        generation,
        doc: target.doc,
        tree: doc.tree.clone(),
        base: doc.base,
        picture_size: doc.size,
        view: target.view,
        width: target.size.0,
        height: target.size.1,
        backdrop: target.backdrop,
        stop: None,
        idle: false,
    }
}

/// True when `frame` gives the same pixels as a render for `target`: it is
/// of the same document and colors, at the same zoom, and covers the window.
fn frame_holds(frame: &Frame, target: &Target) -> bool {
    frame.doc == target.doc
        && frame.backdrop == target.backdrop
        && render::holds((frame.width, frame.height), frame.view, target.size, target.view)
}

/// What a background render is for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum IdleKind {
    /// The open picture, with a margin around the window.
    Around,
    /// The whole drawing, small, for zooming out.
    Whole,
    /// The prepared picture, with effects the other way.
    Prepared,
}

/// A background render on its way.
struct Idle {
    generation: u64,
    /// What it is drawn for, so a failed one isn't tried again.
    target: Target,
    kind: IdleKind,
    /// Set to stop it.
    stop: Arc<AtomicBool>,
}

/// The open file parsed with its effects the other way, and a render of it.
struct Prepared {
    doc: Document,
    id: u64,
    frame: Option<Frame>,
}

/// A copy of `frame` shrunk so its longest side is at most `OVERVIEW_SIDE`.
fn overview_of(frame: &Frame) -> Frame {
    let longest = frame.width.max(frame.height).max(1) as f32;
    let k = (OVERVIEW_SIDE / longest).min(1.0);
    let width = ((frame.width as f32 * k).ceil() as u32).max(1);
    let height = ((frame.height as f32 * k).ceil() as u32).max(1);
    let view = View { scale: frame.view.scale * k, tx: frame.view.tx * k, ty: frame.view.ty * k };
    let mut pixels = vec![frame.backdrop.canvas; width as usize * height as usize];
    render::blit_preview(&frame.pixels, (frame.width, frame.height), frame.view, &mut pixels, (width, height), view, None);
    Frame { view, width, height, pixels, ..*frame }
}

/// What a row of the app menu does.
#[derive(Debug, Clone, Copy, PartialEq)]
enum MenuAction {
    /// Open the file in the listed app with this index.
    Editor(usize),
    /// Show Windows' own chooser.
    OtherApp,
    /// Nothing: a placeholder row.
    None,
}

/// The document, view, window size and colors a frame is drawn for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Target {
    doc: u64,
    view: View,
    size: (u32, u32),
    backdrop: Backdrop,
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        let mut attributes = Window::default_attributes()
            .with_title(APP_NAME)
            .with_inner_size(LogicalSize::new(DEFAULT_SIZE.0, DEFAULT_SIZE.1));
        // Open where the window was when the app last closed.
        if let Some(place) = self.start_place(event_loop) {
            attributes = attributes
                .with_inner_size(LogicalSize::new(place.size.0, place.size.1))
                .with_maximized(place.maximized);
            if let Some((x, y)) = place.position {
                attributes = attributes.with_position(PhysicalPosition::new(x, y));
            }
        }
        // The Wayland app ID and X11 WM_CLASS. Desktops match it to
        // peregrineview.desktop for the taskbar icon and window grouping.
        #[cfg(target_os = "linux")]
        let attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attributes.with_name("peregrineview", "peregrineview")
        };
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Rc::new(window),
            Err(e) => {
                eprintln!("could not create window: {e}");
                event_loop.exit();
                return;
            }
        };
        let surface = Context::new(window.clone())
            .and_then(|context| Surface::new(&context, window.clone()));
        let surface = match surface {
            Ok(surface) => surface,
            Err(e) => {
                eprintln!("could not create drawing surface: {e}");
                event_loop.exit();
                return;
            }
        };
        if let Some(doc) = &self.doc {
            window.set_title(&format!("{} – {APP_NAME}", doc.name));
        }
        self.text = TextRenderer::new();
        if let Some(theme) = window.theme() {
            self.set_theme(theme);
        }
        self.viewport = window.inner_size();
        self.scale_factor = window.scale_factor();
        self.gfx = Some(Gfx { window, surface });
        self.place_changed = true;
        self.apply_icons();
        eprintln!("window created {:?} after start", self.started.elapsed());
        self.refit();
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Loaded { id, .. } if id != self.load_id => {
                eprintln!("load dropped: a newer one was started");
            }
            AppEvent::Loaded { path, result, .. } => self.on_loaded(path, result),
            AppEvent::Resolved { id, path } if id == self.load_id => self.on_resolved(path),
            AppEvent::Resolved { .. } => {}
            AppEvent::Prepared { id, result } if id == self.prepare_id => self.on_prepared(result),
            AppEvent::Prepared { .. } => eprintln!("prepare dropped: the open picture changed"),
            AppEvent::FileChanged(path) => {
                if self.doc.as_ref().is_some_and(|doc| doc.path.as_ref() == Some(&path)) {
                    self.reload_at = Some(Instant::now() + RELOAD_DELAY);
                }
            }
            AppEvent::DialogClosed(path) => {
                self.dialog_open = false;
                if let Some(path) = path {
                    self.open(Source::File(path));
                }
            }
            AppEvent::DeleteAnswered { path, confirmed } => {
                self.dialog_open = false;
                if confirmed {
                    self.trash(path);
                }
            }
            AppEvent::Trashed { path, result } => self.on_trashed(path, result),
            AppEvent::Rendered(frame) => self.on_rendered(frame),
            AppEvent::RenderFailed { generation } => self.on_render_failed(generation),
            AppEvent::Picked { key, rgba } => self.on_picked(key, rgba),
            AppEvent::Exported(outcome) => self.on_exported(outcome),
            AppEvent::FolderChecked { path, others } => {
                if self.nav_path.as_ref() == Some(&path) && others != self.nav_others {
                    self.nav_others = others;
                    self.request_redraw();
                }
            }
            AppEvent::FolderChanged => self.folder_check_at = Some(Instant::now() + RELOAD_DELAY),
            AppEvent::Icons(icons) => {
                self.icons = Some(icons);
                self.apply_icons();
            }
            #[cfg(target_os = "macos")]
            AppEvent::OpenFile(path) => self.open(Source::File(path)),
            #[cfg(target_os = "linux")]
            AppEvent::SystemTheme(theme) => self.set_theme(theme),
            #[cfg(windows)]
            AppEvent::OpenWithClosed(ok) => {
                self.dialog_open = false;
                if !ok {
                    self.show_error("This file can't be opened in another app.".into());
                }
            }
            #[cfg(windows)]
            AppEvent::Editors { ext, list } => {
                self.editors = Some((ext, list));
                if self.menu_open {
                    // The rows changed, so start again on the default app.
                    self.menu_highlight = self.first_highlight();
                    self.update_hover();
                    self.request_redraw();
                }
            }
            #[cfg(windows)]
            AppEvent::EditorOpened { editor, result } => {
                use crate::platform::windows::OpenError;
                match result {
                    Ok(()) => {}
                    Err(OpenError::NotInstalled) => {
                        self.show_error(format!("{} isn't installed any more. Pick another app.", editor.name));
                        self.open_menu();
                    }
                    Err(OpenError::Failed(_)) => {
                        self.show_error(format!("This file can't be opened in {}.", editor.name));
                    }
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Noted only now: while a window maximizes, Windows reports the move
        // before winit knows it is maximized.
        if std::mem::take(&mut self.place_changed) {
            self.remember_place();
        }
        let now = Instant::now();
        if self.settle_at.is_some_and(|at| now >= at) {
            self.settle_at = None;
            self.request_sharp();
            self.schedule_background();
        }
        if self.banner.as_ref().is_some_and(|b| now >= b.until) {
            self.banner = None;
            self.request_redraw();
        }
        if self.reload_at.is_some_and(|at| now >= at) {
            eprintln!("file changed on disk, reloading");
            self.reload();
        }
        if self.folder_check_at.is_some_and(|at| now >= at) {
            self.check_folder();
        }
        if self.tooltip_at.is_some_and(|at| now >= at) {
            self.tooltip_at = None;
            if self.drag_from.is_none() && self.pressed.is_none() {
                self.tooltip = self.hovered;
                self.request_redraw();
            }
        }
        let next = [self.settle_at, self.banner.as_ref().map(|b| b.until), self.reload_at, self.folder_check_at, self.tooltip_at]
            .into_iter()
            .flatten()
            .min();
        event_loop.set_control_flow(match next {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::DroppedFile(path) => {
                self.file_hovering = false;
                self.open(Source::File(path));
            }
            WindowEvent::HoveredFile(_) => {
                self.file_hovering = true;
                self.request_redraw();
            }
            WindowEvent::HoveredFileCancelled => {
                self.file_hovering = false;
                self.request_redraw();
            }
            WindowEvent::ThemeChanged(theme) => self.set_theme(theme),
            WindowEvent::CursorLeft { .. } => {
                self.hovered = None;
                self.cursor_in = false;
                self.hide_tooltip();
                self.request_redraw();
            }
            WindowEvent::Resized(size) => {
                self.on_resized(size);
                self.place_changed = true;
            }
            WindowEvent::Moved(_) => self.place_changed = true,
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.on_scale_factor_changed(scale_factor);
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::CursorMoved { position, .. } => self.on_cursor_moved(position),
            // A release can be missed while another window has focus.
            WindowEvent::Focused(false) => {
                self.drag_from = None;
                if self.pressed.take().is_some() {
                    self.request_redraw();
                }
                self.close_menu();
                self.close_export();
            }
            // Linux sends no ThemeChanged, so check again when the user comes back.
            #[cfg(target_os = "linux")]
            WindowEvent::Focused(true) => {
                crate::platform::linux::spawn_theme_query(self.proxy.clone());
            }
            WindowEvent::MouseInput { state, button, .. } => self.on_mouse_button(state, button),
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(delta),
            WindowEvent::PinchGesture { delta, .. } if delta.is_finite() => {
                self.zoom_at((1.0 + delta as f32).max(0.01), self.cursor);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.on_key(&event);
                if self.exit_requested {
                    event_loop.exit();
                }
            }
            WindowEvent::RedrawRequested => self.redraw(),
            _ => {}
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Saved now and not on a thread, which would stop when the app does.
        settings::save_now(&self.settings());
    }
}

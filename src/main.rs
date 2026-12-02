#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod color;
mod export;
mod icon;
mod loader;
mod nav;
mod platform;
mod render;
mod settings;
mod text;
mod ui;
mod view;
mod watch;

use std::path::PathBuf;
use std::time::Instant;

use winit::event_loop::{ControlFlow, EventLoop};

/// Messages from background threads to the event loop.
pub enum AppEvent {
    /// A load finished. `path` is the file it tried, when there was one.
    Loaded { id: u64, path: Option<PathBuf>, result: Result<loader::Document, loader::LoadError> },
    /// Next or Previous picked this file; its load is still running.
    Resolved { id: u64, path: PathBuf },
    /// The open file, parsed again with its effects the other way, is ready.
    Prepared { id: u64, result: Result<loader::Document, loader::LoadError> },
    /// The app icon is ready to put on the window.
    Icons(icon::IconImages),
    /// The open file changed on disk.
    FileChanged(PathBuf),
    Rendered(render::Frame),
    /// There wasn't memory to draw render job `generation`.
    RenderFailed { generation: u64 },
    /// The picture's own color at the color picker's pixel, as premultiplied RGBA.
    Picked { key: render::PickKey, rgba: [u8; 4] },
    /// How a Save PNG or Copy is going, or how it went.
    Exported(export::Outcome),
    /// Whether the folder of `path` has SVGs other than it, for Next and Previous.
    FolderChecked { path: PathBuf, others: bool },
    /// An SVG other than the open file was added to, removed from or renamed in its folder.
    FolderChanged,
    /// The Open dialog closed, with the chosen file if there is one.
    DialogClosed(Option<PathBuf>),
    /// The user answered whether to move `path` to the trash.
    DeleteAnswered { path: PathBuf, confirmed: bool },
    /// Moving `path` to the trash finished.
    Trashed { path: PathBuf, result: Result<(), platform::trash::TrashError> },
    /// A file was opened from Finder.
    #[cfg(target_os = "macos")]
    OpenFile(PathBuf),
    /// The desktop's light or dark preference, which winit doesn't report on Linux.
    #[cfg(target_os = "linux")]
    SystemTheme(winit::window::Theme),
    /// The "Open with" chooser closed; false when it failed.
    #[cfg(windows)]
    OpenWithClosed(bool),
    /// The apps that can open files ending in `ext`.
    #[cfg(windows)]
    Editors { ext: String, list: Vec<platform::Editor> },
    /// Opening the file in `editor` finished.
    #[cfg(windows)]
    EditorOpened { editor: platform::Editor, result: Result<(), platform::windows::OpenError> },
}

fn main() {
    let start = Instant::now();
    let path = std::env::args_os().nth(1).map(PathBuf::from);

    let event_loop = match EventLoop::<AppEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(e) => {
            eprintln!("could not create event loop: {e}");
            std::process::exit(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);

    let renderer = match render::Renderer::spawn(event_loop.create_proxy()) {
        Ok(renderer) => renderer,
        Err(e) => {
            eprintln!("could not start render thread: {e}");
            std::process::exit(1);
        }
    };

    icon::spawn_load(event_loop.create_proxy());
    #[cfg(target_os = "macos")]
    platform::macos::install_open_handler(event_loop.create_proxy());
    #[cfg(target_os = "linux")]
    platform::linux::spawn_theme_query(event_loop.create_proxy());

    // The app starts parsing the file right away, while the window is being created.
    let mut app = app::App::new(start, renderer, event_loop.create_proxy(), path);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("event loop error: {e}");
        std::process::exit(1);
    }
}

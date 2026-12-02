//! Reads an SVG and parses it into a usvg tree on a background thread.
//! Handles gzip, text encodings and the size rules (viewBox, content bounds, real units).

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use resvg::tiny_skia::Transform;
use resvg::usvg;
use winit::event_loop::EventLoopProxy;

use crate::AppEvent;

/// SVGs larger than this, on disk or once unzipped, are refused. Parsing one
/// takes several times its size in memory, and running out stops the app.
/// It also stops zip bombs.
const MAX_SVG_BYTES: u64 = 512 * 1024 * 1024;
/// Turns off every filter (blur, shadow and the like) while parsing. A
/// small blur over a large area can take seconds to draw, so effects stay
/// off until the user turns them on. `!important` wins over the SVG's own styles.
const NO_EFFECTS_CSS: &str = "* { filter: none !important; }";

/// Where an SVG comes from.
pub enum Source {
    File(PathBuf),
    /// SVG code pasted from the clipboard.
    Text(String),
    /// The next or previous SVG in the folder of `from`.
    Neighbor { from: PathBuf, forward: bool },
}

pub struct Document {
    pub tree: Arc<usvg::Tree>,
    /// The file, or None for pasted SVG code.
    pub path: Option<PathBuf>,
    pub name: String,
    /// The size of the file on disk, or None for pasted SVG code.
    pub file_size: Option<u64>,
    /// The picture's size in CSS pixels, as shown at 100%.
    pub size: (f32, f32),
    /// Maps tree coordinates to picture coordinates, for SVGs whose size had
    /// to be worked out from the viewBox or the content.
    pub base: Transform,
    /// True when the SVG uses filters, which shows the Effects button.
    pub has_effects: bool,
    /// True when the filters were drawn; false when they were turned off.
    pub effects: bool,
    /// The SVG code, for pasted SVG code, so it can be parsed again.
    pub pasted: Option<String>,
    /// Everything the SVG draws, page included, as (x, y, width, height) in
    /// picture coordinates. None when it all lies on the page.
    pub bounds: Option<(f32, f32, f32, f32)>,
}

#[derive(Debug)]
pub enum LoadError {
    NotFound,
    Unreadable,
    TooLarge,
    NotSvg,
    Broken { line: u32 },
    Empty,
    TooManyElements,
    NoOtherFiles,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::NotFound => write!(f, "The file was deleted or moved."),
            LoadError::Unreadable => write!(f, "This file can't be read."),
            LoadError::TooLarge => write!(f, "This file is too large to open."),
            LoadError::NotSvg => write!(f, "This file isn't an SVG."),
            LoadError::Broken { line } => write!(f, "This SVG has broken code near line {line}."),
            LoadError::Empty => write!(f, "This SVG has nothing to draw."),
            LoadError::TooManyElements => write!(f, "This SVG has too many elements to draw."),
            LoadError::NoOtherFiles => write!(f, "There are no other SVGs in this folder."),
        }
    }
}

/// Starts a thread that loads `source`, with or without its `effects`, and
/// sends the result, tagged with `id`, to the event loop.
pub fn spawn_load(id: u64, source: Source, effects: bool, proxy: EventLoopProxy<AppEvent>) {
    let spawned = std::thread::Builder::new()
        .name("loader".into())
        .spawn(move || {
            let (path, result) = resolve_and_load(source, effects, |path| {
                // Say which file Next or Previous picked before the slow parse.
                let _ = proxy.send_event(AppEvent::Resolved { id, path: path.to_path_buf() });
            });
            if let Err(e) = &result {
                let what = path.as_ref().map_or("pasted text".into(), |p| p.display().to_string());
                eprintln!("load failed: {what}: {e:?}");
            }
            // Fails only when the event loop has already exited.
            let _ = proxy.send_event(AppEvent::Loaded { id, path, result });
        });
    if let Err(e) = spawned {
        eprintln!("could not start loader thread: {e}");
    }
}

/// Starts a thread that loads `source` with or without its `effects`, to
/// have it ready for when the user turns them on or off. Sends the result,
/// tagged with `id`, as `AppEvent::Prepared`.
pub fn spawn_prepare(id: u64, source: Source, effects: bool, proxy: EventLoopProxy<AppEvent>) {
    let spawned = std::thread::Builder::new().name("prepare".into()).spawn(move || {
        let result = load(&source, effects);
        if let Err(e) = &result {
            eprintln!("prepare failed: {e:?}");
        }
        let _ = proxy.send_event(AppEvent::Prepared { id, result });
    });
    if let Err(e) = spawned {
        eprintln!("could not start prepare thread: {e}");
    }
}

/// Finds the file to open, then loads it. Returns the file it tried.
fn resolve_and_load(
    source: Source,
    effects: bool,
    resolved: impl FnOnce(&Path),
) -> (Option<PathBuf>, Result<Document, LoadError>) {
    let source = match source {
        Source::Neighbor { from, forward } => match neighbor_of(&from, forward) {
            Ok(path) => {
                resolved(&path);
                Source::File(path)
            }
            Err(e) => return (None, Err(e)),
        },
        source => source,
    };
    let path = match &source {
        Source::File(path) => Some(path.clone()),
        _ => None,
    };
    (path, load(&source, effects))
}

fn neighbor_of(from: &Path, forward: bool) -> Result<PathBuf, LoadError> {
    let dir = from.parent().ok_or(LoadError::NoOtherFiles)?;
    let files = crate::nav::list_svgs(dir).map_err(|e| {
        eprintln!("could not list {}: {e}", dir.display());
        LoadError::NotFound
    })?;
    match crate::nav::neighbor(&files, from, forward) {
        Some(next) if next.file_name() != from.file_name() => Ok(next.clone()),
        _ => Err(LoadError::NoOtherFiles),
    }
}

pub fn load(source: &Source, effects: bool) -> Result<Document, LoadError> {
    let start = Instant::now();
    let doc = match source {
        Source::File(path) => {
            let bytes = read_file(path, MAX_SVG_BYTES)?;
            let file_size = bytes.len() as u64;
            let bytes = if is_gzip(&bytes) { gunzip(&bytes)? } else { bytes };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let mut doc = parse(&decode_text(bytes), path.parent(), name, Some(path.clone()), effects)?;
            doc.file_size = Some(file_size);
            doc
        }
        Source::Text(text) => {
            let mut doc = parse(text, None, "Pasted SVG".into(), None, effects)?;
            doc.pasted = Some(text.clone());
            doc
        }
        // Resolved to a file before loading.
        Source::Neighbor { .. } => return Err(LoadError::NoOtherFiles),
    };
    eprintln!("parsed {} in {:?}", doc.name, start.elapsed());
    Ok(doc)
}

fn parse(
    text: &str,
    resources_dir: Option<&Path>,
    name: String,
    path: Option<PathBuf>,
    effects: bool,
) -> Result<Document, LoadError> {
    let root = root_svg_tag(text).ok_or(LoadError::NotSvg)?;

    let has_effects = uses_filters(text);
    let mut options = usvg::Options {
        resources_dir: resources_dir.map(Path::to_path_buf),
        style_sheet: (has_effects && !effects).then(|| NO_EFFECTS_CSS.to_string()),
        image_href_resolver: usvg::ImageHrefResolver { resolve_data: data_resolver(), ..Default::default() },
        ..usvg::Options::default()
    };
    // System fonts are slow to load, so only load them when the SVG has text.
    if text.contains("<text") || text.contains(":text") {
        options.fontdb = system_fonts();
        options.font_resolver = font_resolver();
    }

    let tree = usvg::Tree::from_str(text, &options).map_err(|e| match e {
        usvg::Error::ParsingFailed(e) => LoadError::Broken { line: e.pos().row },
        usvg::Error::ElementsLimitReached => LoadError::TooManyElements,
        usvg::Error::InvalidSize => LoadError::Empty,
        usvg::Error::NotAnUtf8Str
        | usvg::Error::MalformedGZip
        | usvg::Error::SvgzFeatureNotEnabled => LoadError::NotSvg,
    })?;

    let (size, base) = picture_size(&tree, &root)?;
    let bounds = drawing_bounds(&tree, size, base);
    Ok(Document { tree: Arc::new(tree), path, name, file_size: None, size, base, has_effects, effects, pasted: None, bounds })
}

/// The area everything in `tree` draws on, joined with the page (`size`), in
/// picture coordinates. None when it all lies on the page. Drawings made in
/// Inkscape often keep parts outside the page.
fn drawing_bounds(tree: &usvg::Tree, size: (f32, f32), base: Transform) -> Option<(f32, f32, f32, f32)> {
    let drawn = tree.root().abs_layer_bounding_box().transform(base)?;
    let left = drawn.left().min(0.0);
    let top = drawn.top().min(0.0);
    let right = drawn.right().max(size.0);
    let bottom = drawn.bottom().max(size.1);
    let outside = left < -1.0 || top < -1.0 || right > size.0 + 1.0 || bottom > size.1 + 1.0;
    let finite = [left, top, right, bottom].iter().all(|v| v.is_finite());
    (outside && finite).then_some((left, top, right - left, bottom - top))
}

/// Whether `text` puts a filter on anything: a `filter` attribute or style
/// property whose value isn't `none`. A filter that is only defined and
/// never used doesn't count.
fn uses_filters(text: &str) -> bool {
    text.match_indices("filter").any(|(i, word)| {
        // Not part of a longer name, like `filterUnits` or `backdrop-filter`.
        let before = text[..i].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':')) {
            return false;
        }
        let rest = text[i + word.len()..].trim_start();
        let Some(value) = rest.strip_prefix('=').or_else(|| rest.strip_prefix(':')) else { return false };
        let value = value.trim_start().trim_start_matches(['"', '\'']).trim_start();
        !value.is_empty() && !value.starts_with("none")
    })
}

/// Reads embedded images the way usvg does, but when the data URL names a
/// type usvg doesn't know (like `img/png` or `application/octet-stream`),
/// tells the image by its bytes instead of dropping it, as browsers do.
fn data_resolver() -> usvg::ImageHrefDataResolverFn<'static> {
    let resolve = usvg::ImageHrefResolver::default_data_resolver();
    Box::new(move |mime, data, opts| match mime {
        "image/jpg" | "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/svg+xml" | "text/plain" => resolve(mime, data, opts),
        // usvg's text/plain rule checks the bytes for an image, then tries SVG.
        _ => resolve("text/plain", data, opts),
    })
}

/// The system fonts, loaded the first time an SVG with text opens and then
/// shared, so opening or reloading the next one doesn't scan them again.
fn system_fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let start = Instant::now();
            let mut fontdb = usvg::fontdb::Database::new();
            fontdb.load_system_fonts();
            eprintln!("loaded {} fonts in {:?}", fontdb.len(), start.elapsed());
            Arc::new(fontdb)
        })
        .clone()
}

/// Picks fonts the way usvg does, then maps each picked font file once.
/// Otherwise fontdb opens and maps the file again for every piece of text
/// and every glyph, which made SVGs with many labels several times slower to open.
fn font_resolver() -> usvg::FontResolver<'static> {
    let select_font = usvg::FontResolver::default_font_selector();
    let select_fallback = usvg::FontResolver::default_fallback_selector();
    usvg::FontResolver {
        select_font: Box::new(move |font, fontdb| {
            let id = select_font(font, fontdb)?;
            map_once(fontdb, id);
            Some(id)
        }),
        select_fallback: Box::new(move |c, used, fontdb| {
            let id = select_fallback(c, used, fontdb)?;
            map_once(fontdb, id);
            Some(id)
        }),
    }
}

/// Keeps the file of font `id` mapped in `fontdb`. usvg hands the resolver
/// its own copy of the database for one parse, so the mapping ends with it.
fn map_once(fontdb: &mut Arc<usvg::fontdb::Database>, id: usvg::fontdb::ID) {
    // Only fonts still read from their file need it, and checking first
    // avoids copying the database for nothing.
    let from_file = fontdb.face(id).is_some_and(|face| matches!(face.source, usvg::fontdb::Source::File(_)));
    if from_file {
        // SAFETY: fontdb maps the same file on every use anyway; this keeps
        // one mapping for the parse instead of making a new one each time.
        // A font file rewritten during the parse could still change under it.
        unsafe { Arc::make_mut(fontdb).make_shared_face_data(id) };
    }
}

/// Applies the size rules (viewBox, content bounds, real units) on top of the size usvg worked out.
fn picture_size(tree: &usvg::Tree, root: &RootTag) -> Result<((f32, f32), Transform), LoadError> {
    let tree_size = (tree.size().width(), tree.size().height());
    let width_missing = is_missing_length(root.width.as_deref());
    let height_missing = is_missing_length(root.height.as_deref());
    let view_box = root.view_box.as_deref().and_then(parse_view_box);

    match view_box {
        // Missing or percentage sizes: use the viewBox size.
        Some((vw, vh)) if width_missing && height_missing => {
            let base = Transform::from_scale(vw / tree_size.0, vh / tree_size.1);
            Ok(((vw, vh), base))
        }
        Some(_) => Ok((tree_size, Transform::identity())),
        // No viewBox and only one size: keep it, and take the other from how
        // far the drawing reaches, so it all shows.
        None if width_missing != height_missing => {
            // usvg sizes such a file by the drawing alone, so read the given size here.
            let bounds = tree.root().abs_stroke_bounding_box();
            let given = |value: &Option<String>, reach: f32| value.as_deref().and_then(parse_length).unwrap_or(reach);
            let width = if width_missing { bounds.right() } else { given(&root.width, bounds.right()) };
            let height = if height_missing { bounds.bottom() } else { given(&root.height, bounds.bottom()) };
            if !(width > 0.0 && height > 0.0) {
                return Err(LoadError::Empty);
            }
            Ok(((width, height), Transform::identity()))
        }
        // No viewBox and no size: measure the drawing itself.
        None if width_missing && height_missing => {
            let bounds = tree.root().abs_stroke_bounding_box();
            if !(bounds.width() > 0.0 && bounds.height() > 0.0) {
                return Err(LoadError::Empty);
            }
            let base = Transform::from_translate(-bounds.x(), -bounds.y());
            Ok(((bounds.width(), bounds.height()), base))
        }
        None => Ok((tree_size, Transform::identity())),
    }
}

/// Reads the file at `path`, refusing one larger than `limit` bytes before
/// reading it, and stopping there if it grows while being read.
fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>, LoadError> {
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => LoadError::NotFound,
        _ => {
            eprintln!("read failed: {}: {e}", path.display());
            LoadError::Unreadable
        }
    };
    let file = std::fs::File::open(path).map_err(failed)?;
    let len = file.metadata().map_err(failed)?.len();
    if len > limit {
        eprintln!("{} is {len} bytes", path.display());
        return Err(LoadError::TooLarge);
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(len as usize).is_err() {
        return Err(LoadError::TooLarge);
    }
    // The file can grow between the size check and the read.
    file.take(limit + 1).read_to_end(&mut bytes).map_err(failed)?;
    if bytes.len() as u64 > limit {
        return Err(LoadError::TooLarge);
    }
    Ok(bytes)
}

fn is_gzip(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b])
}

fn gunzip(bytes: &[u8]) -> Result<Vec<u8>, LoadError> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .take(MAX_SVG_BYTES + 1)
        .read_to_end(&mut out)
        .map_err(|e| {
            eprintln!("gunzip failed: {e}");
            LoadError::NotSvg
        })?;
    if out.len() as u64 > MAX_SVG_BYTES {
        return Err(LoadError::TooLarge);
    }
    Ok(out)
}

/// Decodes UTF-8 (with or without BOM) and UTF-16 (LE or BE, with or without
/// BOM). Anything that isn't valid UTF-8 is read as Latin-1, which keeps
/// older files with a few accented characters readable. Valid UTF-8, by far
/// the most common, keeps `bytes` instead of copying them.
fn decode_text(mut bytes: Vec<u8>) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        bytes.drain(..3);
        return String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, u16::from_be_bytes);
    }
    // UTF-16 without a BOM: the first character is `<` or white space, both
    // ASCII, so one of its two bytes is 0. UTF-8 text never starts with a 0.
    let starts_xml = |b: u8| b == b'<' || b.is_ascii_whitespace();
    match bytes[..] {
        [b, 0, ..] if starts_xml(b) => return decode_utf16(&bytes, u16::from_le_bytes),
        [0, b, ..] if starts_xml(b) => return decode_utf16(&bytes, u16::from_be_bytes),
        _ => {}
    }
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => e.as_bytes().iter().map(|&b| char::from(b)).collect(),
    }
}

fn decode_utf16(bytes: &[u8], from_bytes: fn([u8; 2]) -> u16) -> String {
    let (units, _) = bytes.as_chunks::<2>();
    char::decode_utf16(units.iter().map(|&pair| from_bytes(pair)))
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// The size attributes of the root `<svg>` element.
#[derive(Debug, Default, PartialEq)]
struct RootTag {
    width: Option<String>,
    height: Option<String>,
    view_box: Option<String>,
}

/// Finds the root element and returns its size attributes, or None if the
/// root element isn't `<svg>`. Skips the XML declaration, comments,
/// processing instructions and the DOCTYPE.
fn root_svg_tag(text: &str) -> Option<RootTag> {
    let mut rest = text;
    loop {
        rest = &rest[rest.find('<')?..];
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = &after[after.find("-->")? + 3..];
        } else if let Some(after) = rest.strip_prefix("<?") {
            rest = &after[after.find("?>")? + 2..];
        } else if let Some(after) = rest.strip_prefix("<!") {
            // A DOCTYPE, possibly with an internal subset in brackets.
            let end = match (after.find('['), after.find('>')) {
                (Some(open), Some(close)) if open < close => {
                    let close_bracket = open + after[open..].find(']')?;
                    close_bracket + after[close_bracket..].find('>')?
                }
                (_, close) => close?,
            };
            rest = &after[end + 1..];
        } else {
            break;
        }
    }

    let tag = &rest[1..];
    let name_end = tag.find(|c: char| c.is_whitespace() || c == '>' || c == '/')?;
    let name = &tag[..name_end];
    let local_name = name.rsplit(':').next()?;
    if local_name != "svg" {
        return None;
    }

    let mut root = RootTag::default();
    let mut attrs = &tag[name_end..];
    loop {
        attrs = attrs.trim_start();
        if attrs.is_empty() || attrs.starts_with('>') || attrs.starts_with('/') {
            break;
        }
        let eq = attrs.find('=')?;
        let key = attrs[..eq].trim();
        let after_eq = attrs[eq + 1..].trim_start();
        let quote = after_eq.chars().next().filter(|&q| q == '"' || q == '\'')?;
        let value_end = after_eq[1..].find(quote)?;
        let value = after_eq[1..1 + value_end].trim().to_owned();
        match key {
            "width" => root.width = Some(value),
            "height" => root.height = Some(value),
            "viewBox" => root.view_box = Some(value),
            _ => {}
        }
        attrs = &after_eq[value_end + 2..];
    }
    Some(root)
}

/// True for a missing, empty, `auto` or percentage width or height.
fn is_missing_length(value: Option<&str>) -> bool {
    match value.map(str::trim) {
        None | Some("") | Some("auto") => true,
        Some(v) => v.ends_with('%'),
    }
}

/// Converts a length like "300", "20px" or "5cm" to pixels at 96 DPI. None
/// for a unit that needs a font or a parent size, like `em` or `%`.
fn parse_length(value: &str) -> Option<f32> {
    let value = value.trim();
    // The unit is the letters at the end, so "1e2" is a number with no unit.
    let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &value[number.len()..];
    let per_unit = match unit {
        "" | "px" => 1.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        _ => return None,
    };
    let length = number.trim().parse::<f32>().ok()? * per_unit;
    (length.is_finite() && length > 0.0).then_some(length)
}

/// Returns the width and height of a valid viewBox.
fn parse_view_box(value: &str) -> Option<(f32, f32)> {
    let numbers: Vec<f32> = value
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    match numbers[..] {
        [_, _, w, h] if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() => Some((w, h)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    fn load_text(text: &str) -> Result<Document, LoadError> {
        parse(text, None, "test".into(), None, true)
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    const SQUARE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><rect width="40" height="30"/></svg>"#;

    #[test]
    fn gzip_is_detected_by_bytes() {
        assert!(is_gzip(&gzip(b"<svg/>")));
        assert!(!is_gzip(b"<svg/>"));
        assert!(!is_gzip(&[0x1f]));
        assert_eq!(gunzip(&gzip(SQUARE.as_bytes())).unwrap(), SQUARE.as_bytes());
        assert!(matches!(gunzip(&[0x1f, 0x8b, 0, 0]), Err(LoadError::NotSvg)));
    }

    #[test]
    fn decodes_utf8_with_and_without_bom() {
        assert_eq!(decode_text("<svg>é</svg>".into()), "<svg>é</svg>");
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice("<svg>é</svg>".as_bytes());
        assert_eq!(decode_text(with_bom), "<svg>é</svg>");
    }

    #[test]
    fn decodes_utf16() {
        let text = "<svg>é</svg>";
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(decode_text([&[0xFF, 0xFE][..], &le].concat()), text);
        assert_eq!(decode_text([&[0xFE, 0xFF][..], &be].concat()), text);
        assert_eq!(decode_text(le), text);
        assert_eq!(decode_text(be), text);
        // No BOM, and a line break before the first tag.
        let text = "
<svg/>";
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(decode_text(le), text);
        assert_eq!(decode_text(be), text);
    }

    #[test]
    fn invalid_utf8_reads_as_latin1() {
        assert_eq!(decode_text(b"<svg>caf\xe9</svg>".to_vec()), "<svg>café</svg>");
        // After a UTF-8 BOM, bad bytes become replacement characters.
        assert_eq!(decode_text(b"\xEF\xBB\xBF<svg>\xff</svg>".to_vec()), "<svg>\u{FFFD}</svg>");
    }

    #[test]
    fn files_over_the_limit_are_refused() {
        let dir = std::env::temp_dir().join(format!("peregrineview-large-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("large.svg");
        std::fs::write(&path, SQUARE).unwrap();
        let len = SQUARE.len() as u64;
        assert!(matches!(read_file(&path, len - 1), Err(LoadError::TooLarge)));
        assert_eq!(read_file(&path, len).unwrap(), SQUARE.as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_root_svg_tag() {
        let text = r#"<?xml version="1.0"?>
            <!-- <svg width="1"> in a comment -->
            <!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "x.dtd" [ <!ENTITY a "b"> ]>
            <svg:svg xmlns:svg="http://www.w3.org/2000/svg" width='10mm'
                height = "50%" viewBox="0 0 10 20"><rect/></svg:svg>"#;
        let root = root_svg_tag(text).unwrap();
        assert_eq!(root.width.as_deref(), Some("10mm"));
        assert_eq!(root.height.as_deref(), Some("50%"));
        assert_eq!(root.view_box.as_deref(), Some("0 0 10 20"));
        assert_eq!(root_svg_tag("<svg/>"), Some(RootTag::default()));
    }

    #[test]
    fn rejects_non_svg_roots() {
        assert_eq!(root_svg_tag("<html><svg/></html>"), None);
        assert_eq!(root_svg_tag("just text"), None);
        assert_eq!(root_svg_tag("<svgfoo/>"), None);
        assert_eq!(root_svg_tag(""), None);
    }

    #[test]
    fn missing_lengths() {
        assert!(is_missing_length(None));
        assert!(is_missing_length(Some("")));
        assert!(is_missing_length(Some("100%")));
        assert!(is_missing_length(Some(" auto ")));
        assert!(!is_missing_length(Some("10")));
        assert!(!is_missing_length(Some("2in")));
    }

    #[test]
    fn length_parsing() {
        assert_eq!(parse_length("300"), Some(300.0));
        assert_eq!(parse_length(" 20px "), Some(20.0));
        assert!(approx(parse_length("2.54cm").unwrap(), 96.0));
        assert!(approx(parse_length("1e2").unwrap(), 100.0));
        assert_eq!(parse_length("6pc"), Some(96.0));
        assert_eq!(parse_length("2em"), None);
        assert_eq!(parse_length("0"), None);
        assert_eq!(parse_length("-5"), None);
        assert_eq!(parse_length("wide"), None);
    }

    #[test]
    fn view_box_parsing() {
        assert_eq!(parse_view_box("0 0 100 50"), Some((100.0, 50.0)));
        assert_eq!(parse_view_box("-5,-5, 10,20"), Some((10.0, 20.0)));
        assert_eq!(parse_view_box("0 0 0 50"), None);
        assert_eq!(parse_view_box("0 0 100"), None);
        assert_eq!(parse_view_box("a b c d"), None);
    }

    #[test]
    fn absolute_size() {
        let doc = load_text(SQUARE).unwrap();
        assert_eq!(doc.size, (40.0, 30.0));
        assert_eq!(doc.base, Transform::identity());
    }

    #[test]
    fn physical_units_convert_at_96_dpi() {
        let doc = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1in" height="2.54cm"><rect width="5" height="5"/></svg>"#).unwrap();
        assert!(approx(doc.size.0, 96.0) && approx(doc.size.1, 96.0));
        let doc = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg" width="72pt" height="6pc"><rect width="5" height="5"/></svg>"#).unwrap();
        assert!(approx(doc.size.0, 96.0) && approx(doc.size.1, 96.0));
    }

    #[test]
    fn missing_size_uses_view_box() {
        let doc = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 150"><rect width="300" height="150"/></svg>"#).unwrap();
        assert_eq!(doc.size, (300.0, 150.0));
    }

    #[test]
    fn percentage_size_counts_as_missing() {
        let doc = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg" width="50%" height="25%" viewBox="0 0 300 150"><rect width="300" height="150"/></svg>"#).unwrap();
        assert_eq!(doc.size, (300.0, 150.0));
        // The base transform undoes the percentage scale usvg applied.
        let tree = doc.tree.size();
        assert!(approx(tree.width() * doc.base.sx, 300.0));
        assert!(approx(tree.height() * doc.base.sy, 150.0));
    }

    #[test]
    fn no_size_and_no_view_box_uses_content_bounds() {
        let doc = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg"><rect x="500" y="200" width="80" height="40"/></svg>"#).unwrap();
        assert_eq!(doc.size, (80.0, 40.0));
        assert_eq!(doc.base, Transform::from_translate(-500.0, -200.0));
    }

    #[test]
    fn one_size_keeps_it_and_measures_the_other() {
        let doc = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg" width="300"><rect x="10" y="20" width="80" height="40"/></svg>"#).unwrap();
        assert_eq!(doc.size, (300.0, 60.0));
        assert_eq!(doc.base, Transform::identity());
        let doc = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg" width="3in" height="50%"><rect x="10" y="20" width="80" height="40"/></svg>"#).unwrap();
        assert_eq!(doc.size, (288.0, 60.0));
        let doc = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg" height="200"><rect x="10" y="20" width="80" height="40"/></svg>"#).unwrap();
        assert_eq!(doc.size, (90.0, 200.0));
    }

    #[test]
    fn empty_svg_without_size_is_an_error() {
        let result = load_text(r#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#);
        assert!(matches!(result, Err(LoadError::Empty)));
    }

    #[test]
    fn errors_have_plain_messages() {
        assert!(matches!(load_text("hello"), Err(LoadError::NotSvg)));
        assert!(matches!(load_text("<html/>"), Err(LoadError::NotSvg)));
        let broken = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">\n<rect/>\n<circle r=\"4\"\n</svg>";
        let err = load_text(broken).err().unwrap();
        assert!(matches!(err, LoadError::Broken { line: 4 }), "{err:?}");
        assert_eq!(err.to_string(), "This SVG has broken code near line 4.");
    }

    #[test]
    fn finds_filters_in_use() {
        assert!(uses_filters(r#"<g filter="url(#a)">"#));
        assert!(uses_filters(r#"<g filter = 'url(#a)'>"#));
        assert!(uses_filters(r#"<g style="opacity:0.5;filter:url(#a)">"#));
        assert!(uses_filters("<style>.s { filter: blur(2px) }</style>"));
        assert!(!uses_filters(r#"<filter id="a" filterUnits="userSpaceOnUse"><feGaussianBlur/></filter>"#));
        assert!(!uses_filters(r#"<g style="filter:none" filter="none">"#));
        assert!(!uses_filters(r#"<g style="backdrop-filter:blur(2px)">"#));
    }

    #[test]
    fn effects_can_be_turned_off() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
            <style>rect { filter: url(#b) !important }</style>
            <filter id="b"><feGaussianBlur stdDeviation="2"/></filter>
            <rect width="10" height="10" filter="url(#b)" style="filter:url(#b)"/>
        </svg>"#;
        let on = parse(svg, None, "test".into(), None, true).unwrap();
        assert!(on.has_effects && on.effects);
        assert!(!on.tree.filters().is_empty());
        let off = parse(svg, None, "test".into(), None, false).unwrap();
        assert!(off.has_effects && !off.effects);
        assert!(off.tree.filters().is_empty());
        assert!(!load_text(SQUARE).unwrap().has_effects);
    }

    #[test]
    fn embedded_images_with_a_wrong_type_still_show() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        for mime in ["image/png", "img/png", "application/octet-stream"] {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10">
                <image width="10" height="10" xlink:href="data:{mime};base64,{PNG}"/></svg>"#
            );
            let doc = load_text(&svg).unwrap();
            // A dropped image leaves nothing in the tree.
            assert!(doc.tree.root().has_children(), "{mime}");
        }
    }

    #[test]
    fn finds_drawings_outside_the_page() {
        assert_eq!(load_text(SQUARE).unwrap().bounds, None);
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30">
            <rect width="40" height="30"/><rect x="-20" y="10" width="10" height="50"/>
        </svg>"#;
        let (x, y, w, h) = load_text(svg).unwrap().bounds.unwrap();
        assert!(approx(x, -20.0) && approx(y, 0.0) && approx(w, 60.0) && approx(h, 60.0), "{x} {y} {w} {h}");
        // With a viewBox, the bounds are in picture coordinates, not the viewBox's.
        let scaled = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30" viewBox="0 0 4 3">
            <rect x="4" width="1" height="3"/>
        </svg>"#;
        let (x, _, w, _) = load_text(scaled).unwrap().bounds.unwrap();
        assert!(approx(x, 0.0) && approx(w, 50.0), "{x} {w}");
    }

    #[test]
    fn loads_svgz_and_utf16_files() {
        let dir = std::env::temp_dir().join(format!("peregrineview-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let svgz = dir.join("plain-name.svg");
        std::fs::write(&svgz, gzip(SQUARE.as_bytes())).unwrap();
        assert_eq!(load(&Source::File(svgz), true).unwrap().size, (40.0, 30.0));

        let utf16 = dir.join("utf16.svg");
        let bytes: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(SQUARE.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        std::fs::write(&utf16, bytes).unwrap();
        assert_eq!(load(&Source::File(utf16), true).unwrap().size, (40.0, 30.0));

        let missing = dir.join("missing.svg");
        assert!(matches!(load(&Source::File(missing), true), Err(LoadError::NotFound)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

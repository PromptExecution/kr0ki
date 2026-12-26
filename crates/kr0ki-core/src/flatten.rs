//! Rasterize SVG bytes to PNG locally, in-process — no headless-Chromium companion
//! (PRD-KR0KI-001 NFR3), pure Rust via `resvg`/`usvg`/`tiny-skia`.
//!
//! Some Kroki-family formats only draw as SVG: Kroki itself rejects a PNG request
//! for `nomnoml`, `d2`, and `wavedrom` with "Unsupported output format". Rather than
//! tracking that support matrix by hand (and drifting when it changes upstream),
//! [`crate::RenderService`] always asks the backend for native PNG first and only
//! flattens here on rejection — see its module docs.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::{Semaphore, SemaphorePermit};
use usvg::roxmltree::{self, NodeId};

use crate::raster_memory::cost;

#[derive(Debug, thiserror::Error)]
pub enum FlattenError {
    #[error("invalid SVG: {0}")]
    InvalidSvg(String),
    #[error("SVG has zero-sized viewport")]
    ZeroSized,
    /// The diagram asks for more memory than one PNG may take: the source is at fault.
    #[error(
        "a PNG of this diagram ({0}) would take too much memory or time; make it smaller or ask for SVG"
    )]
    TooLarge(String),
    #[error("PNG encode failed: {0}")]
    Encode(String),
}

/// The most memory one PNG may take while it is drawn, by estimate. [`turn`] is for one at a
/// time.
///
/// kr0ki's container may use 512 MiB and one CPU (`deploy/kr0ki-local.pod.yaml`): this, 160 MiB
/// for a `d2` or `dot` running at the same time (`native_render::Limits`), and the server itself.
/// There may be as many of those children as there are CPUs: give it 160 MiB more for each.
///
/// It is 84 million pixels at 4 bytes each, but a masked or translucent part of the picture is
/// drawn into buffers of its own. d2 masks its connections: a large one of 18000 x 2000 pixels
/// needs three times its own size and is refused, one of 10000 x 2500 is drawn.
const MAX_RASTER_BYTES: f64 = 320.0 * 1024.0 * 1024.0;

/// The most characters of `<text>`. Their outlines are laid out before the size of the picture
/// is known, at 0.4 to 1.2 KB each, in a time that grows with the square of a line's length.
/// d2 stops at 1024 shapes, so this is a hundred characters for every one of them.
const MAX_TEXT_CHARS: f64 = 100_000.0;
const BYTES_PER_CHAR: f64 = 1200.0;

/// The most XML nodes, copies made by `<use>` included. 1000 shapes of d2 or dot take 20 000.
const MAX_NODES: u32 = 200_000;
/// Measured: 700 for a small `<path>`.
const BYTES_PER_NODE: f64 = 800.0;
/// Path data grows when it is parsed. Measured: 6 for the shortest commands.
const BYTES_PER_BYTE: f64 = 6.0;

/// The most seconds one PNG may take to draw, by estimate: as long as a native renderer may take
/// for the SVG. Nothing can stop the drawing once it has begun. The largest sketched pictures of d2
/// that fit in the memory take 10. Not in the estimate: to compress a picture that is all lines, 7 s
/// for 16 million pixels.
const MAX_DRAW_SECONDS: f64 = 20.0;

/// How long a request waits for its turn, and how many wait. Each one holds its source, which may
/// be 2 MiB.
const MAX_WAIT: Duration = Duration::from_secs(30);
const MAX_WAITING: usize = 16;

/// There are too many PNGs to draw at the moment.
#[derive(Debug, thiserror::Error)]
#[error("busy drawing other PNGs; try again later or ask for SVG")]
pub(crate) struct Busy;

/// One request at a time, a few waiting, the rest turned away.
struct Queue {
    turn: Semaphore,
    /// For those waiting and the one whose turn it is.
    places: Semaphore,
}

impl Queue {
    const fn new() -> Self {
        Self {
            turn: Semaphore::const_new(1),
            places: Semaphore::const_new(MAX_WAITING + 1),
        }
    }

    async fn turn(&self) -> Result<Turn<'_>, Busy> {
        let place = self.places.try_acquire().map_err(|_| Busy)?;
        let turn = tokio::time::timeout(MAX_WAIT, self.turn.acquire())
            .await
            .map_err(|_| Busy)?
            .expect("never closed");
        Ok(Turn {
            _turn: turn,
            _place: place,
        })
    }
}

pub(crate) struct Turn<'a> {
    _turn: SemaphorePermit<'a>,
    _place: SemaphorePermit<'a>,
}

/// Wait for the turn to make a PNG. Take it *before* the SVG is made: that alone can be 16 MiB, and
/// every request that waits with one adds to the memory limit, which is for one.
pub(crate) async fn turn() -> Result<Turn<'static>, Busy> {
    static QUEUE: Queue = Queue::new();
    QUEUE.turn().await
}

/// [`svg_to_png`] away from the async threads.
pub(crate) async fn render_png(turn: Turn<'static>, svg: Vec<u8>) -> Result<Vec<u8>, FlattenError> {
    tokio::task::spawn_blocking(move || {
        // Moved in here, because the drawing goes on when the request is dropped.
        let _turn = turn;
        svg_to_png(&svg)
    })
    .await
    .unwrap_or_else(|e| Err(FlattenError::Encode(e.to_string())))
}

/// Render `svg` to PNG bytes at the SVG's own intrinsic pixel size (no upscaling).
pub fn svg_to_png(svg: &[u8]) -> Result<Vec<u8>, FlattenError> {
    // usvg starts with an empty font database and does not load SVG CSS
    // webfonts. In particular, D2's generated family names need an installed
    // fallback; otherwise valid <text> silently disappears from the PNG.
    let options = usvg::Options {
        fontdb: raster_fonts(),
        // usvg's default opens `<image href="/some/path">` from disk, and a diagram source
        // can put any path there. Embedded `data:` images still draw.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            // An SVG in one is a document of its own, parsed (and unzipped, and nested) as a side
            // effect of reading this one, before anything can be said about its size. It is left
            // out. `text/plain` is an SVG too, if nothing else fits.
            resolve_data: Box::new(|mime, data, options| match mime {
                "image/svg+xml" | "text/plain" => None,
                _ => usvg::ImageHrefResolver::default_data_resolver()(mime, data, options),
            }),
        },
        ..usvg::Options::default()
    };
    let svg = std::str::from_utf8(svg).map_err(|e| FlattenError::InvalidSvg(e.to_string()))?;
    // As `usvg::Tree::from_str` does it.
    let xml = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: MAX_NODES,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(svg, xml).map_err(|e| match e {
        roxmltree::Error::NodesLimitReached => {
            FlattenError::TooLarge(format!("over {MAX_NODES} elements"))
        }
        e => FlattenError::InvalidSvg(e.to_string()),
    })?;
    let content = expanded(&doc);
    if content.chars > MAX_TEXT_CHARS || content.nodes > f64::from(MAX_NODES) {
        return Err(FlattenError::TooLarge(format!(
            "{} characters of text, {} elements",
            content.chars, content.nodes
        )));
    }
    let tree = usvg::Tree::from_xmltree(&doc, &options)
        .map_err(|e| FlattenError::InvalidSvg(e.to_string()))?;

    let size = tree.size().to_int_size();
    let cost = cost(&tree, size.width(), size.height(), MAX_DRAW_SECONDS);
    let peak = cost.peak_bytes
        + content.chars * BYTES_PER_CHAR
        + content.nodes * BYTES_PER_NODE
        + svg.len() as f64 * BYTES_PER_BYTE;
    // The other way round, a NaN would pass.
    let fits = peak <= MAX_RASTER_BYTES && cost.seconds <= MAX_DRAW_SECONDS;
    if !fits {
        return Err(FlattenError::TooLarge(format!(
            "{} x {} pixels",
            size.width(),
            size.height()
        )));
    }
    let mut pixmap =
        tiny_skia::Pixmap::new(size.width(), size.height()).ok_or(FlattenError::ZeroSized)?;

    resvg::render(&tree, tiny_skia::Transform::default(), &mut pixmap.as_mut());

    encode(pixmap).map_err(|e| FlattenError::Encode(e.to_string()))
}

/// What `usvg` will have to build. In `f64`, because `<use>` of `<use>` multiplies.
#[derive(Clone, Copy, Default)]
struct Content {
    nodes: f64,
    /// Characters in `<text>`.
    chars: f64,
}

/// The content of `doc` with every `<use>` replaced by what it refers to.
fn expanded(doc: &roxmltree::Document) -> Content {
    // Of a repeated id the first counts, as for `usvg`.
    let mut ids: HashMap<&str, NodeId> = HashMap::new();
    for node in doc.descendants() {
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_insert(node.id());
        }
    }
    // `None`: being counted. A `<use>` inside its own target is an error that `usvg` skips.
    let mut done: HashMap<NodeId, Option<Content>> = HashMap::new();
    // A stack, not recursion: elements can be nested deeper than a thread's stack.
    let mut open = vec![(doc.root().id(), false)];
    while let Some((id, visited)) = open.pop() {
        let node = doc.get_node(id).expect("an id of this document");
        let target = matches!(node.tag_name().name(), "use" | "tref")
            .then(|| {
                let href = node
                    .attribute("href")
                    .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")))?;
                ids.get(href.trim().strip_prefix('#')?).copied()
            })
            .flatten();
        let parts = node.children().map(|n| n.id()).chain(target);
        if visited {
            let mut sum = Content {
                nodes: 1.0,
                chars: 0.0,
            };
            if node.is_text() && node.ancestors().any(|n| n.tag_name().name() == "text") {
                sum.chars = node.text().map_or(0, |t| t.chars().count()) as f64;
            }
            for part in parts.filter_map(|id| done.get(&id).copied().flatten()) {
                sum.nodes += part.nodes;
                sum.chars += part.chars;
            }
            done.insert(id, Some(sum));
        } else if let std::collections::hash_map::Entry::Vacant(entry) = done.entry(id) {
            entry.insert(None);
            open.push((id, true));
            open.extend(parts.map(|id| (id, false)));
        }
    }
    done[&doc.root().id()].unwrap_or_default()
}

/// `Pixmap::encode_png`, but it consumes the pixmap: that one copies it, which doubles the
/// memory a PNG takes.
fn encode(pixmap: tiny_skia::Pixmap) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, pixmap.width(), pixmap.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&pixmap.take_demultiplied())?;
    writer.finish()?;
    Ok(out)
}

fn raster_fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    Arc::clone(FONTS.get_or_init(|| {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        let families: BTreeSet<String> = fonts
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
            .collect();
        // The OCI renderer supplies DejaVu. Elsewhere, choose an available
        // family deterministically rather than font-directory iteration order.
        let fallback = if families.contains("DejaVu Sans") {
            Some("DejaVu Sans".to_owned())
        } else {
            families.iter().next().cloned()
        };
        if let Some(fallback) = fallback {
            // usvg's default selector tries the generic serif family after
            // any unavailable named family, including D2's CSS webfont names.
            fonts.set_serif_family(fallback.clone());
            fonts.set_sans_serif_family(fallback.clone());
            fonts.set_monospace_family(if families.contains("DejaVu Sans Mono") {
                "DejaVu Sans Mono".to_owned()
            } else {
                fallback
            });
        }
        Arc::new(fonts)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="red"/></svg>"#;

    #[test]
    fn flattens_a_simple_svg_to_a_valid_png() {
        let png = svg_to_png(SAMPLE_SVG.as_bytes()).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG signature");
    }

    #[test]
    fn rasterized_labels_use_installed_fonts_for_missing_svg_families() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="180" height="50">
            <rect width="180" height="50" fill="white"/>
            <text x="8" y="34" font-family="d2-generated-webfont-unavailable" font-size="24" fill="#0A0F25">Observe</text>
        </svg>"##;
        let png = svg_to_png(svg).unwrap();
        let pixmap = tiny_skia::Pixmap::decode_png(&png).unwrap();
        let dark_pixels = pixmap
            .pixels()
            .iter()
            .filter(|pixel| pixel.red() < 80 && pixel.green() < 80 && pixel.blue() < 80)
            .count();
        assert!(
            dark_pixels > 100,
            "SVG labels disappeared from PNG; install a system font for rasterization"
        );
    }

    #[test]
    fn a_linked_file_on_disk_is_not_drawn_into_the_png() {
        // A valid image the process may read, linked the way a diagram source can link one.
        let black = svg_to_png(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20"/></svg>"#,
        )
        .unwrap();
        let path = std::env::temp_dir().join(format!("kr0ki-flatten-{}.png", std::process::id()));
        std::fs::write(&path, black).unwrap();
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><image href="{}" width="20" height="20"/></svg>"#,
            path.display()
        );
        let png = svg_to_png(svg.as_bytes()).unwrap();
        let _ = std::fs::remove_file(&path);
        let pixmap = tiny_skia::Pixmap::decode_png(&png).unwrap();
        assert!(
            pixmap.pixels().iter().all(|p| p.alpha() == 0),
            "a local file ended up in the PNG"
        );
    }

    fn too_large(svg: &str) {
        let got = svg_to_png(svg.as_bytes()).map(|png| png.len());
        assert!(matches!(got, Err(FlattenError::TooLarge(_))), "{got:?}");
    }

    #[test]
    fn an_image_that_would_exhaust_memory_is_refused_before_it_is_allocated() {
        // What dot answers for `digraph{a[width=200,height=200]}`: 19211 pixels square, 1.4 GB.
        too_large(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="14408pt" height="14408pt" viewBox="0 0 14408 14408"><rect width="9" height="9"/></svg>"#,
        );
        // Neither the product of the sides nor its size in bytes fits its integer type.
        for side in ["4294967295", "1e30", "3e38"] {
            too_large(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}"/>"#
            ));
        }
    }

    #[test]
    fn a_big_diagram_still_renders() {
        // 36 million pixels.
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="18000" height="2000"><rect width="9" height="9"/></svg>"#;
        let png = svg_to_png(svg.as_bytes()).unwrap();
        assert_eq!(png[16..24], [0, 0, 0x46, 0x50, 0, 0, 0x07, 0xd0]);

        // d2 masks each connection, and one can go from corner to corner.
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="6000" height="2000"><mask id="m" maskUnits="userSpaceOnUse" width="6000" height="2000"><rect width="6000" height="2000" fill="white"/></mask><path d="M0 0L6000 2000" stroke="blue" mask="url(#m)"/></svg>"#;
        svg_to_png(svg.as_bytes()).unwrap();
    }

    #[test]
    fn a_small_image_cannot_hide_large_buffers() {
        let within = |body: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="2000" height="2000">{body}</svg>"#
            )
        };
        let nested = |attr: &str, n: usize| {
            format!(
                "{}<rect width=\"2000\" height=\"2000\"/>{}",
                format!("<g {attr}>").repeat(n),
                "</g>".repeat(n)
            )
        };
        // Every nested translucent group is one more buffer of the size of the image.
        svg_to_png(within(&nested("opacity=\".5\"", 3)).as_bytes()).unwrap();
        too_large(&within(&nested("opacity=\".5\"", 30)));
        too_large(&within(&format!(
            r#"<mask id="m">{}</mask><rect width="2000" height="2000" mask="url(#m)"/>"#,
            nested("opacity=\".5\"", 30)
        )));
        too_large(&within(&format!(
            r#"<filter id="f">{}</filter>{}"#,
            "<feOffset dx=\"1\"/>".repeat(30),
            nested("filter=\"url(#f)\"", 1)
        )));
        too_large(&within(
            r##"<pattern id="p" patternUnits="userSpaceOnUse" width="20000" height="20000"><path d="M0 0h9v9z"/></pattern><rect width="9" height="9" fill="url(#p)"/>"##,
        ));

        // A `data:` image is decoded at its own size, whatever size it is drawn at. The bytes
        // are only a PNG header: that is all the size takes.
        let bomb = "iVBORw0KGgoAAAANSUhEUgAAdTAAAHUwAQAAAAA=";
        too_large(&within(&format!(
            r#"<image width="9" height="9" href="data:image/png;base64,{bomb}"/>"#
        )));
    }

    #[test]
    fn a_picture_that_would_take_minutes_is_refused() {
        // One small file, decoded again for every shape that shows it: 300 took a minute. Only the
        // header of the PNG is real, so nothing is drawn, but its size is known.
        let icon = "iVBORw0KGgoAAAANSUhEUgAAFXwAABV8CAI=";
        let svg = |images: usize| {
            let image =
                format!(r#"<image width="9" height="9" href="data:image/png;base64,{icon}"/>"#);
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9">{}</svg>"#,
                image.repeat(images)
            )
        };
        svg_to_png(svg(10).as_bytes()).unwrap();
        too_large(&svg(300));

        // dot draws `style=radial` like this. 1000 large ones, one on the other, took over 75 s.
        let svg = |shapes: usize| {
            let shape = r##"<rect width="2000" height="2000" fill="url(#r)"/>"##;
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="2000" height="2000"><radialGradient id="r"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></radialGradient>{}</svg>"#,
                shape.repeat(shapes)
            )
        };
        svg_to_png(svg(1).as_bytes()).unwrap();
        too_large(&svg(1000));

        // 140 edges that go to and fro 500 times took 89 s.
        let svg = |edges: usize| {
            let edge = format!(
                r#"<path fill="none" stroke="red" d="M0 0{}"/>"#,
                "L2000 1990L9 5".repeat(250)
            );
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="2000" height="2000">{}</svg>"#,
                edge.repeat(edges)
            )
        };
        svg_to_png(svg(1).as_bytes()).unwrap();
        too_large(&svg(140));
    }

    #[test]
    fn few_nested_references_that_stand_for_many_elements_are_refused() {
        // Every level draws the one below 8 times: 8^7 squares of 9 x 9 pixels, in 5 KB.
        let mut levels =
            String::from(r#"<clipPath id="c0"><rect width="9" height="9"/></clipPath>"#);
        for i in 1..=7 {
            let square = format!(
                r##"<rect width="9" height="9" clip-path="url(#c{})"/>"##,
                i - 1
            );
            levels += &format!(r#"<clipPath id="c{i}">{}</clipPath>"#, square.repeat(8));
        }
        too_large(&format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9">{levels}<rect width="9" height="9" clip-path="url(#c7)"/></svg>"##
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn requests_wait_a_while_for_their_turn_and_only_a_few_do() {
        let queue = Queue::new();
        let first = queue.turn().await.unwrap();
        let waiting: Vec<_> = (0..MAX_WAITING).map(|_| queue.turn()).collect();
        let mut waiting = Box::pin(futures_util::future::join_all(waiting));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        // No place left: refused at once.
        assert!(matches!(
            futures_util::poll!(Box::pin(queue.turn())),
            std::task::Poll::Ready(Err(Busy))
        ));
        // Nobody's turn comes, and they give up.
        assert!(waiting.await.iter().all(|t| t.is_err()));
        drop(first);
        drop(queue.turn().await.unwrap());
        assert_eq!(queue.places.available_permits(), MAX_WAITING + 1);
    }

    #[test]
    fn more_text_than_anyone_can_read_is_refused_before_it_is_laid_out() {
        // One `<text>` per line, as dot writes a label: 900 KB of this took over 1.8 GB.
        let svg = |lines: usize| {
            let line = format!("<text y=\"9\">{}</text>", "x".repeat(200));
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9">{}</svg>"#,
                line.repeat(lines)
            )
        };
        svg_to_png(svg(50).as_bytes()).unwrap();
        too_large(&svg(501));
    }

    #[test]
    fn copies_made_by_use_are_counted() {
        let svg = |body: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="9" height="9">{body}</svg>"#
            )
        };
        let line = format!("<text y=\"9\">{}</text>", "x".repeat(200));
        let texts = format!("<defs><g id=\"a\">{}</g></defs>", line.repeat(50));
        svg_to_png(svg(&format!("{texts}<use href=\"#a\"/>")).as_bytes()).unwrap();
        too_large(&svg(&(texts.clone() + &"<use href=\"#a\"/>".repeat(10))));
        too_large(&svg(&(texts + &"<use xlink:href=\"#a\"/>".repeat(10))));

        // Each level doubles the one before: 2^40 rectangles.
        let mut levels = String::from(r#"<g id="l0"><rect width="1" height="1"/></g>"#);
        for i in 1..=40 {
            let below = i - 1;
            levels +=
                &format!(r##"<g id="l{i}"><use href="#l{below}"/><use href="#l{below}"/></g>"##);
        }
        too_large(&svg(&format!("<defs>{levels}</defs><use href=\"#l40\"/>")));
        // One that contains itself is no larger for it.
        let own = r##"<g id="a"><use href="#a"/><rect width="1" height="1"/></g>"##;
        svg_to_png(svg(own).as_bytes()).unwrap();
        // `usvg` takes the first of two elements with the same id.
        let twice = format!(
            "<defs><g id=\"a\">{}</g><g id=\"a\"/></defs>",
            line.repeat(50)
        );
        too_large(&svg(&(twice + &"<use href=\"#a\"/>".repeat(10))));
    }

    #[test]
    fn an_svg_in_a_data_image_is_left_out() {
        // 50 lines of text, drawn 300 times: 21 KB that took over 512 MiB.
        let line = format!("<text y='9'>{}</text>", "x".repeat(200));
        let inner = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><rect width='9' height='9'/><defs><g id='a'>{}</g></defs>{}</svg>",
            line.repeat(50),
            "<use href='#a'/>".repeat(300)
        )
        .replace('<', "%3C")
        .replace('#', "%23");
        for mime in ["image/svg+xml", "text/plain"] {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><image width="9" height="9" href="data:{mime},{inner}"/></svg>"#
            );
            let png = svg_to_png(svg.as_bytes()).unwrap();
            let pixmap = tiny_skia::Pixmap::decode_png(&png).unwrap();
            assert!(pixmap.pixels().iter().all(|p| p.alpha() == 0), "{mime}");
        }
    }

    #[test]
    fn a_gzipped_svg_in_a_data_image_is_not_unpacked() {
        // A black square, 9 x 9.
        let gz = "H4sIAAAAAAAC/7MpLktXqMjNySu2VcooKSmw0tcvLy/XKzfWyy9K1zcyMDDQB6pQUijPTCnJsFWyVFLISM1MzygBMe1sChJLMhRSbJV8DRQMMizLLD0MqpT07WxAWuwABkhLZ1oAAAA=";
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><image width="9" height="9" href="data:image/svg+xml;base64,{gz}"/></svg>"#
        );
        let pixmap = tiny_skia::Pixmap::decode_png(&svg_to_png(svg.as_bytes()).unwrap()).unwrap();
        assert!(pixmap.pixels().iter().all(|p| p.alpha() == 0));
    }

    #[test]
    fn invalid_svg_is_rejected() {
        let err = svg_to_png(b"not an svg").unwrap_err();
        assert!(matches!(err, FlattenError::InvalidSvg(_)));
    }

    #[test]
    fn zero_sized_svg_is_rejected() {
        // usvg itself rejects a degenerate 0x0 viewport at parse time, so this
        // surfaces as InvalidSvg rather than reaching the post-parse ZeroSized
        // check — either way it must not panic or silently produce a 0-byte PNG.
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="0" height="0"></svg>"#;
        assert!(svg_to_png(svg.as_bytes()).is_err());
    }
}

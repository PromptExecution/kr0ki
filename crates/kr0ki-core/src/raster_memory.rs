//! How much memory and time `resvg` will take to rasterize an SVG, worked out before it starts.
//!
//! The size of the picture is not enough. `resvg` draws every translucent, masked, clipped or
//! filtered group into a buffer of its own, decodes an embedded image at the image's own size,
//! and never says no; and a diagram source can put a whole SVG or PNG in a `data:` icon. So this
//! walks the tree the way `resvg::render` does and adds up the buffers that exist together, and
//! the time for every pixel drawn. `f64` so that no size, however silly, can overflow.

use usvg::tiny_skia_path::{Path, PathSegment, Point};
use usvg::{
    filter::Kind, ClipPath, Group, ImageKind, Mask, Node, Opacity, Paint, Pattern, Rect, Transform,
};

/// RGBA, one byte each.
const BYTES_PER_PIXEL: f64 = 4.0;
/// A `Pixmap` and the one-byte-per-pixel `Mask` made from it.
const PIXMAP_AND_MASK: f64 = 1.25;
/// The worst decoder (a progressive JPEG) holds 6 bytes per pixel of its own besides the RGBA.
const DECODED_IMAGE: f64 = 2.5;
/// `resvg` clips a layer to the picture plus two pictures' worth on every side.
const LAYER_LIMIT: f64 = 25.0;

/// Nanoseconds, measured on one core of a cloud machine and rounded up. Only an order of magnitude.
/// Per pixel, if not said otherwise.
mod ns {
    /// Per element, however small.
    pub const NODE: f64 = 5_000.0;
    /// Per pixel of the length of an outline.
    pub const OUTLINE: f64 = 100.0;
    /// An opaque colour.
    pub const PLAIN: f64 = 0.25;
    pub const TRANSLUCENT: f64 = 3.0;
    /// A gradient, or a pattern that has been drawn.
    pub const SHADED: f64 = 10.0;
    /// To clear a buffer and draw it into the one below.
    pub const LAYER: f64 = 8.0;
    /// To make a mask or a clip path and apply it.
    pub const MASK: f64 = 15.0;
    pub const DECODE: f64 = 10.0;
    pub const FILTER: f64 = 15.0;
}

/// What a drawing takes.
pub(crate) struct Cost {
    /// In the buffers that exist at one time.
    pub peak_bytes: f64,
    /// For everything that is drawn, one thing after the other.
    pub seconds: f64,
}

/// What drawing `tree` at `width` x `height` takes, or as much of it as is over `max_seconds`: a
/// few nested references can stand for more elements than anyone can count.
pub(crate) fn cost(tree: &usvg::Tree, width: u32, height: u32, max_seconds: f64) -> Cost {
    let canvas = f64::from(width) * f64::from(height);
    let mut walk = Walk {
        time: ns::LAYER * canvas,
        max_time: max_seconds * 1e9,
    };
    let layers = walk.children(
        tree.root(),
        Transform::identity(),
        canvas,
        canvas * LAYER_LIMIT,
    );
    Cost {
        peak_bytes: (canvas + layers) * BYTES_PER_PIXEL,
        seconds: walk.time / 1e9,
    }
}

fn area(width: f32, height: f32) -> f64 {
    f64::from(width) * f64::from(height)
}

/// The part of `bounds` that can be drawn into a buffer of `target` pixels, at most.
fn drawn(bounds: Rect, ts: Transform, target: f64) -> f64 {
    bounds
        .transform(ts)
        .map_or(0.0, |b| area(b.width() + 1.0, b.height() + 1.0).min(target))
}

/// The pixels along the lines of `path`, but not those of its horizontal and vertical ones, which
/// are ten times faster to draw (and d2 masks every connection with a rectangle).
fn outline(path: &Path, ts: Transform) -> f64 {
    let (mut first, mut last, mut length) = (Point::zero(), Point::zero(), 0.0);
    for segment in path.segments() {
        // A curve is no longer than the lines between its control points.
        let (points, count) = match segment {
            PathSegment::MoveTo(p) => {
                first = p;
                last = p;
                ts.map_point(&mut last);
                continue;
            }
            PathSegment::LineTo(a) => ([a; 3], 1),
            PathSegment::QuadTo(a, b) => ([a, b, b], 2),
            PathSegment::CubicTo(a, b, c) => ([a, b, c], 3),
            PathSegment::Close => ([first; 3], 1),
        };
        for mut to in points.into_iter().take(count) {
            ts.map_point(&mut to);
            let (x, y) = ((to.x - last.x).abs(), (to.y - last.y).abs());
            if x > 0.0 && y > 0.0 {
                length += f64::from(x) + f64::from(y);
            }
            last = to;
        }
    }
    length
}

/// Adds up the time on its way. The functions return the pixels of the buffers that exist
/// together: things are drawn one after the other, so the largest counts, not the sum.
struct Walk {
    time: f64,
    max_time: f64,
}

impl Walk {
    /// Count one element. `false`: there have been too many already, do not look into it.
    fn visit(&mut self) -> bool {
        self.time += ns::NODE;
        self.time <= self.max_time
    }

    fn max<T>(&mut self, of: impl IntoIterator<Item = T>, f: impl Fn(&mut Self, T) -> f64) -> f64 {
        of.into_iter()
            .fold(0.0, |peak, item| f64::max(peak, f(self, item)))
    }

    /// What drawing the children of `group` into a buffer of `target` pixels takes besides that
    /// buffer.
    fn children(&mut self, group: &Group, ts: Transform, target: f64, limit: f64) -> f64 {
        self.max(group.children(), |walk, node| {
            if !walk.visit() {
                return 0.0;
            }
            match node {
                Node::Group(g) => walk.layer(g, ts, target, limit),
                Node::Text(t) => walk.layer(t.flattened(), ts, target, limit),
                Node::Image(image) => match image.kind() {
                    ImageKind::SVG(tree) => {
                        walk.time += ns::LAYER * target;
                        target + walk.children(tree.root(), ts, target, target * LAYER_LIMIT)
                    }
                    _ => {
                        let own = area(image.size().width(), image.size().height());
                        walk.time +=
                            ns::DECODE * own + ns::SHADED * drawn(image.bounding_box(), ts, target);
                        DECODED_IMAGE * own
                    }
                },
                Node::Path(path) => walk.path(path, ts, target, limit),
            }
        })
    }

    fn path(&mut self, path: &usvg::Path, ts: Transform, target: f64, limit: f64) -> f64 {
        let own = drawn(path.stroke_bounding_box(), ts, target);
        let outline = ns::OUTLINE * outline(path.data(), ts);
        let paints = [
            path.fill().map(|f| (f.paint(), f.opacity())),
            path.stroke().map(|s| (s.paint(), s.opacity())),
        ];
        self.max(paints.into_iter().flatten(), |walk, (paint, opacity)| {
            let per_pixel = match paint {
                Paint::Color(_) if opacity == Opacity::ONE => ns::PLAIN,
                Paint::Color(_) => ns::TRANSLUCENT,
                _ => ns::SHADED,
            };
            walk.time += outline + per_pixel * own;
            match paint {
                Paint::Pattern(p) => walk.pattern(p, ts, limit),
                _ => 0.0,
            }
        })
    }

    fn layer(&mut self, group: &Group, ts: Transform, target: f64, limit: f64) -> f64 {
        let ts = ts.pre_concat(group.transform());
        if !group.should_isolate() {
            return self.children(group, ts, target, limit);
        }
        let Some(bounds) = group.layer_bounding_box().transform(ts) else {
            return 0.0; // Nor does `resvg` draw it.
        };
        // Two pixels on each side for anti-aliasing, and one for rounding.
        let own = area(bounds.width() + 5.0, bounds.height() + 5.0).min(limit);
        self.time += ns::LAYER * own;
        let filters = self.max(group.filters(), |walk, filter| {
            // Every primitive's result is kept for a later one; the rest is the source and scratch.
            let results = (filter.primitives().len() + 3) as f64 * own;
            walk.time += ns::FILTER * results;
            let images = walk.max(filter.primitives(), |walk, p| match p.kind() {
                Kind::Image(image) => walk.children(image.root(), ts, own, own),
                _ => 0.0,
            });
            results + images
        });
        let children = self.children(group, ts, own, limit);
        let clip = self.max(group.clip_path(), |walk, c| walk.clip(c, own));
        let mask = self.max(group.mask(), |walk, m| walk.mask(m, ts, own, limit));
        own + children.max(filters).max(clip).max(mask)
    }

    fn clip(&mut self, path: &ClipPath, target: f64) -> f64 {
        self.time += ns::MASK * target;
        let parent = self.max(path.clip_path(), |walk, c| walk.clip(c, target));
        PIXMAP_AND_MASK * target + parent.max(self.clipped(path.root(), target))
    }

    /// Clipped groups inside a clip path.
    fn clipped(&mut self, group: &Group, target: f64) -> f64 {
        self.max(group.children(), |walk, node| {
            if !walk.visit() {
                return 0.0;
            }
            match node {
                Node::Group(g) => {
                    let own = walk.max(g.clip_path(), |walk, c| {
                        walk.time += ns::LAYER * target;
                        target + walk.clip(c, target)
                    });
                    own + walk.clipped(g, target)
                }
                _ => {
                    walk.time += ns::PLAIN * target;
                    0.0
                }
            }
        })
    }

    fn mask(&mut self, mask: &Mask, ts: Transform, target: f64, limit: f64) -> f64 {
        self.time += ns::MASK * target;
        let parent = self.max(mask.mask(), |walk, m| walk.mask(m, ts, target, limit));
        PIXMAP_AND_MASK * target + parent.max(self.children(mask.root(), ts, target, limit))
    }

    fn pattern(&mut self, pattern: &Pattern, ts: Transform, limit: f64) -> f64 {
        let (sx, sy) = ts.pre_concat(pattern.transform()).get_scale();
        let own = area(pattern.rect().width() * sx, pattern.rect().height() * sy);
        self.time += ns::LAYER * own;
        own + self.children(pattern.root(), Transform::from_scale(sx, sy), own, limit)
    }
}

//! How much memory and time `resvg` will take to rasterize an SVG, worked out before it starts.
//!
//! The size of the picture is not enough. `resvg` draws every translucent, masked, clipped or
//! filtered group into a buffer of its own, decodes an embedded image at the image's own size,
//! and never says no; and a diagram source can put a whole SVG or PNG in a `data:` icon. So this
//! walks the tree the way `resvg::render` does and adds up the buffers that exist together, and
//! the time for every pixel drawn. `f64` so that no size, however silly, can overflow.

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

/// Nanoseconds per pixel, measured on one core of a cloud machine and rounded up. Only an order of magnitude.
mod ns {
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
#[derive(Clone, Copy, Default)]
pub(crate) struct Cost {
    /// Pixels in the buffers that exist at one time.
    peak: f64,
    /// Nanoseconds for everything that is drawn, one thing after the other.
    time: f64,
}

impl Cost {
    fn new(peak: f64, time: f64) -> Self {
        Self { peak, time }
    }

    /// One after the other: the largest peak counts, not the sum.
    fn then(self, next: Self) -> Self {
        Self::new(self.peak.max(next.peak), self.time + next.time)
    }

    /// The same, while buffers of `peak` pixels exist, which take `time` themselves.
    fn inside(self, peak: f64, time: f64) -> Self {
        Self::new(self.peak + peak, self.time + time)
    }

    pub(crate) fn peak_bytes(self) -> f64 {
        self.peak * BYTES_PER_PIXEL
    }

    pub(crate) fn seconds(self) -> f64 {
        self.time / 1e9
    }
}

/// What drawing `tree` at `width` x `height` takes.
pub(crate) fn cost(tree: &usvg::Tree, width: u32, height: u32) -> Cost {
    let canvas = f64::from(width) * f64::from(height);
    children(
        tree.root(),
        Transform::identity(),
        canvas,
        canvas * LAYER_LIMIT,
    )
    .inside(canvas, ns::LAYER * canvas)
}

fn sum(costs: impl Iterator<Item = Cost>) -> Cost {
    costs.fold(Cost::default(), Cost::then)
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

/// What drawing the children of `group` into a buffer of `target` pixels takes besides that
/// buffer.
fn children(group: &Group, ts: Transform, target: f64, limit: f64) -> Cost {
    sum(group.children().iter().map(|node| match node {
        Node::Group(g) => layer(g, ts, target, limit),
        Node::Text(t) => layer(t.flattened(), ts, target, limit),
        Node::Image(image) => match image.kind() {
            ImageKind::SVG(tree) => children(tree.root(), ts, target, target * LAYER_LIMIT)
                .inside(target, ns::LAYER * target),
            _ => {
                let own = area(image.size().width(), image.size().height());
                Cost::new(
                    DECODED_IMAGE * own,
                    ns::DECODE * own + ns::SHADED * drawn(image.bounding_box(), ts, target),
                )
            }
        },
        Node::Path(path) => {
            let own = drawn(path.stroke_bounding_box(), ts, target);
            let paints = [
                path.fill().map(|f| (f.paint(), f.opacity())),
                path.stroke().map(|s| (s.paint(), s.opacity())),
            ];
            sum(paints.into_iter().flatten().map(|paint| match paint {
                (Paint::Pattern(p), _) => pattern(p, ts, limit).inside(0.0, ns::SHADED * own),
                (Paint::Color(_), o) if o == Opacity::ONE => Cost::new(0.0, ns::PLAIN * own),
                (Paint::Color(_), _) => Cost::new(0.0, ns::TRANSLUCENT * own),
                _ => Cost::new(0.0, ns::SHADED * own),
            }))
        }
    }))
}

fn layer(group: &Group, ts: Transform, target: f64, limit: f64) -> Cost {
    let ts = ts.pre_concat(group.transform());
    if !group.should_isolate() {
        return children(group, ts, target, limit);
    }
    let Some(bounds) = group.layer_bounding_box().transform(ts) else {
        return Cost::default(); // Nor does `resvg` draw it.
    };
    // Two pixels on each side for anti-aliasing, and one for rounding.
    let own = area(bounds.width() + 5.0, bounds.height() + 5.0).min(limit);
    let filters = group.filters().iter().map(|filter| {
        // Every primitive's result is kept for a later one; the rest is the source and scratch.
        let results = (filter.primitives().len() + 3) as f64 * own;
        let images = filter.primitives().iter().map(|p| match p.kind() {
            Kind::Image(image) => children(image.root(), ts, own, own),
            _ => Cost::default(),
        });
        sum(images).inside(results, ns::FILTER * results)
    });
    children(group, ts, own, limit)
        .then(sum(filters))
        .then(group.clip_path().map_or(Cost::default(), |c| clip(c, own)))
        .then(
            group
                .mask()
                .map_or(Cost::default(), |m| mask(m, ts, own, limit)),
        )
        .inside(own, ns::LAYER * own)
}

fn clip(path: &ClipPath, target: f64) -> Cost {
    /// Clipped groups inside a clip path.
    fn nested(group: &Group, target: f64) -> Cost {
        sum(group.children().iter().map(|node| match node {
            Node::Group(g) => {
                let own = g.clip_path().map_or(Cost::default(), |c| {
                    clip(c, target).inside(target, ns::LAYER * target)
                });
                let nested = nested(g, target);
                Cost::new(own.peak + nested.peak, own.time + nested.time)
            }
            _ => Cost::new(0.0, ns::PLAIN * target),
        }))
    }
    let parent = path
        .clip_path()
        .map_or(Cost::default(), |c| clip(c, target));
    parent
        .then(nested(path.root(), target))
        .inside(PIXMAP_AND_MASK * target, ns::MASK * target)
}

fn mask(mask_: &Mask, ts: Transform, target: f64, limit: f64) -> Cost {
    let parent = mask_
        .mask()
        .map_or(Cost::default(), |m| mask(m, ts, target, limit));
    parent
        .then(children(mask_.root(), ts, target, limit))
        .inside(PIXMAP_AND_MASK * target, ns::MASK * target)
}

fn pattern(pattern: &Pattern, ts: Transform, limit: f64) -> Cost {
    let (sx, sy) = ts.pre_concat(pattern.transform()).get_scale();
    let own = area(pattern.rect().width() * sx, pattern.rect().height() * sy);
    children(pattern.root(), Transform::from_scale(sx, sy), own, limit).inside(own, ns::LAYER * own)
}

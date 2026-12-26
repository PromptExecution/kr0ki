//! How much memory `resvg` will take to rasterize an SVG, worked out before it takes any.
//!
//! The size of the picture is not enough. `resvg` draws every translucent, masked, clipped or
//! filtered group into a buffer of its own, decodes an embedded image at the image's own size,
//! and never says no; and a diagram source can put a whole SVG or PNG in a `data:` icon. So this
//! walks the tree the way `resvg::render` does and adds up the buffers that exist together.
//! Buffers are counted in pixels; `f64` so that no size, however silly, can overflow.

use usvg::{filter::Kind, ClipPath, Group, ImageKind, Mask, Node, Paint, Pattern, Transform};

/// RGBA, one byte each.
const BYTES_PER_PIXEL: f64 = 4.0;
/// A `Pixmap` and the one-byte-per-pixel `Mask` made from it.
const PIXMAP_AND_MASK: f64 = 1.25;
/// The worst decoder (a progressive JPEG) holds 6 bytes per pixel of its own besides the RGBA.
const DECODED_IMAGE: f64 = 2.5;
/// `resvg` clips a layer to the picture plus two pictures' worth on every side.
const LAYER_LIMIT: f64 = 25.0;

/// The most memory, in bytes, that drawing `tree` at `width` x `height` takes at one time.
pub(crate) fn peak_bytes(tree: &usvg::Tree, width: u32, height: u32) -> f64 {
    let canvas = f64::from(width) * f64::from(height);
    let layers = children(
        tree.root(),
        Transform::identity(),
        canvas,
        canvas * LAYER_LIMIT,
    );
    (canvas + layers) * BYTES_PER_PIXEL
}

fn max(sizes: impl Iterator<Item = f64>) -> f64 {
    sizes.fold(0.0, f64::max)
}

fn area(width: f32, height: f32) -> f64 {
    f64::from(width) * f64::from(height)
}

/// What drawing the children of `group` into a buffer of `target` pixels takes besides that
/// buffer. They are drawn one after the other, so the largest counts, not the sum.
fn children(group: &Group, ts: Transform, target: f64, limit: f64) -> f64 {
    max(group.children().iter().map(|node| match node {
        Node::Group(g) => layer(g, ts, target, limit),
        Node::Text(t) => layer(t.flattened(), ts, target, limit),
        Node::Image(image) => match image.kind() {
            ImageKind::SVG(tree) => {
                target + children(tree.root(), ts, target, target * LAYER_LIMIT)
            }
            _ => DECODED_IMAGE * area(image.size().width(), image.size().height()),
        },
        Node::Path(path) => {
            let paints = [
                path.fill().map(|f| f.paint()),
                path.stroke().map(|s| s.paint()),
            ];
            max(paints.into_iter().flatten().map(|paint| match paint {
                Paint::Pattern(p) => pattern(p, ts, limit),
                _ => 0.0,
            }))
        }
    }))
}

fn layer(group: &Group, ts: Transform, target: f64, limit: f64) -> f64 {
    let ts = ts.pre_concat(group.transform());
    if !group.should_isolate() {
        return children(group, ts, target, limit);
    }
    let Some(bounds) = group.layer_bounding_box().transform(ts) else {
        return 0.0; // Nor does `resvg` draw it.
    };
    // Two pixels on each side for anti-aliasing, and one for rounding.
    let own = area(bounds.width() + 5.0, bounds.height() + 5.0).min(limit);
    let filters = group.filters().iter().map(|filter| {
        // Every primitive's result is kept for a later one; the rest is the source and scratch.
        let results = (filter.primitives().len() + 3) as f64 * own;
        let images = filter.primitives().iter().map(|p| match p.kind() {
            Kind::Image(image) => children(image.root(), ts, own, own),
            _ => 0.0,
        });
        results + max(images)
    });
    let effects = [
        children(group, ts, own, limit),
        max(filters),
        group.clip_path().map_or(0.0, |c| clip(c, own)),
        group.mask().map_or(0.0, |m| mask(m, ts, own, limit)),
    ];
    own + max(effects.into_iter())
}

fn clip(path: &ClipPath, target: f64) -> f64 {
    /// Clipped groups inside a clip path.
    fn nested(group: &Group, target: f64) -> f64 {
        max(group.children().iter().map(|node| match node {
            Node::Group(g) => {
                let own = g.clip_path().map_or(0.0, |c| target + clip(c, target));
                own + nested(g, target)
            }
            _ => 0.0,
        }))
    }
    let parent = path.clip_path().map_or(0.0, |c| clip(c, target));
    PIXMAP_AND_MASK * target + parent.max(nested(path.root(), target))
}

fn mask(mask_: &Mask, ts: Transform, target: f64, limit: f64) -> f64 {
    let parent = mask_.mask().map_or(0.0, |m| mask(m, ts, target, limit));
    PIXMAP_AND_MASK * target + parent.max(children(mask_.root(), ts, target, limit))
}

fn pattern(pattern: &Pattern, ts: Transform, limit: f64) -> f64 {
    let (sx, sy) = ts.pre_concat(pattern.transform()).get_scale();
    let own = area(pattern.rect().width() * sx, pattern.rect().height() * sy);
    own + children(pattern.root(), Transform::from_scale(sx, sy), own, limit)
}

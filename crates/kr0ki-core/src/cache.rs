//! Content-addressed artifact cache (PRD-KR0KI-001 FR5).
//!
//! P0 is a local filesystem store. The CDN tier (FR5's real target) is decision D5 —
//! `FsCache` is the fallback / origin store that a CDN would sit in front of, and the
//! key derivation here is what that CDN would key on too, so swapping the backend later
//! doesn't change cache identity.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::format::DiagramFormat;

/// Output artifact type. P0 renders SVG; PNG is a later Kroki capability (not all
/// formats support it — Kroki returns 400 when PNG is unavailable for a format).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputKind {
    Svg,
    Png,
}

impl OutputKind {
    pub const fn ext(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
        }
    }

    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Svg => "image/svg+xml",
            Self::Png => "image/png",
        }
    }

    /// Parse from a query-param or header value.
    pub fn from_param(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "svg" => Some(Self::Svg),
            "png" => Some(Self::Png),
            _ => None,
        }
    }
}

/// The cache key for one render request.
///
/// `key = SHA256("kr0ki/v1" ‖ 0x1f ‖ format_slug ‖ 0x1f ‖ output_ext ‖ 0x1f ‖ source)`,
/// lowercase hex. The domain prefix and the `0x1f` (ASCII Unit Separator, cannot appear
/// in a slug/ext) field delimiters make the concatenation unambiguous — no length
/// prefixing needed, no `("a","bc")` vs `("ab","c")` collision.
///
/// NOTE: keyed on the *raw* diagram source as given. The PRD's real key folds in
/// "ledgrrr's per-commit serialized KerML" — that only applies to the SysML-model
/// ingestion path, which P0 does not have. For raw Kroki-family text, the text itself
/// is the whole input.
pub fn cache_key(format: DiagramFormat, output: OutputKind, source: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"kr0ki/v1");
    h.update([0x1f]);
    h.update(format.kroki_slug().as_bytes());
    h.update([0x1f]);
    h.update(output.ext().as_bytes());
    h.update([0x1f]);
    h.update(source.as_bytes());
    let digest = h.finalize();
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// The cache key for one SysML-model render (PLAN-KR0KI-002 §3).
///
/// `key = SHA256("kr0ki/v1" ‖ 0x1f ‖ view_kind ‖ 0x1f ‖ notation ‖ 0x1f ‖ content_hash
///              ‖ 0x1f ‖ rule_set_version)`, lowercase hex. The `content_hash` is the
/// `ModelSnapshot.content_hash` from `kr0ki-sysmlv2-client` — deterministic and
/// order-independent, so a new commit yields a new key and invalidates derived
/// diagrams. `view_kind` is the string form of the view's `ufo_types::SysmlViewKind`
/// (accepted as `&str` here so this crate's cache module stays free of a `ufo-types`
/// dependency). `notation` is the diagram notation slug (`mermaid`, `d2`, …).
///
/// `rule_set_version` is a pattern recognizer's rule-set version hash (e.g.
/// [`crate::k8s_recognizer::KubernetesRecognizer::rule_set_version`]) — a rule-set
/// change (built-in or CRD extension) must invalidate every diagram derived through
/// it. Pass `""` for a source arm with no recognizer in its path yet (the SysML-v2
/// arm: box 2's `ModelSnapshot` already speaks near-box-4 vocabulary, per
/// PLAN-KR0KI-002 §2.2 — no recognizer needed).
pub fn model_cache_key(
    view_kind: &str,
    notation: &str,
    content_hash: &str,
    rule_set_version: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"kr0ki/v1");
    h.update([0x1f]);
    h.update(view_kind.as_bytes());
    h.update([0x1f]);
    h.update(notation.as_bytes());
    h.update([0x1f]);
    h.update(content_hash.as_bytes());
    h.update([0x1f]);
    h.update(rule_set_version.as_bytes());
    let digest = h.finalize();
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Fold the renderer's identity into a [`cache_key`] or [`model_cache_key`].
///
/// Two renderers, or two versions of one, draw the same source as different bytes, and an
/// artifact's key must name one artifact (PRD NFR1; `/cache/{key}` may sit behind a CDN). It is
/// the same rule that puts `rule_set_version` in [`model_cache_key`]: whatever changes the
/// output belongs in the key. `None` (Kroki, whose version kr0ki does not know) leaves the key
/// as it was, so artifacts cached before native rendering existed stay valid.
pub fn renderer_key(key: String, renderer_id: Option<&str>) -> String {
    let Some(renderer_id) = renderer_id else {
        return key;
    };
    let mut h = Sha256::new();
    h.update(b"kr0ki-renderer/v1");
    h.update([0x1f]);
    h.update(key.as_bytes());
    h.update([0x1f]);
    h.update(renderer_id.as_bytes());
    let digest = h.finalize();
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// The cache key for one KubeDiagrams proxy-route render
/// (`POST /render/kubediagram`).
///
/// `key = SHA256("kr0ki-kubediagram/v1" ‖ 0x1f ‖ output ‖ 0x1f ‖ manifest)`,
/// lowercase hex. `manifest` is hashed as raw bytes, not decoded UTF-8 text --
/// this route never validates its body is UTF-8 (it passes raw bytes straight
/// to the worker), so the cache key must not assume that either.
pub fn kubediagram_cache_key(output: &str, manifest: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b"kr0ki-kubediagram/v1");
    h.update([0x1f]);
    h.update(output.as_bytes());
    h.update([0x1f]);
    h.update(manifest);
    let digest = h.finalize();
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Filesystem-backed origin cache. Layout: `<root>/<key[0..2]>/<key>.<ext>` — the
/// two-char shard keeps directory fan-out sane at volume.
#[derive(Debug, Clone)]
pub struct FsCache {
    root: PathBuf,
}

impl FsCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path_for_ext(&self, key: &str, ext: &str) -> PathBuf {
        let shard = &key[..2];
        self.root.join(shard).join(format!("{key}.{ext}"))
    }

    /// Return the cached bytes for this key and extension, or `None` on a
    /// miss. Lower-level than [`FsCache::get`] -- for callers whose output
    /// isn't one of [`OutputKind`]'s two image variants (e.g. the
    /// KubeDiagrams proxy route's `dot_json` output).
    pub async fn get_raw(&self, key: &str, ext: &str) -> std::io::Result<Option<Vec<u8>>> {
        let path = self.path_for_ext(key, ext);
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Store bytes for this key and extension. Write is atomic (temp file +
    /// rename) so a concurrent `get`/`get_raw` never sees a half-written
    /// artifact.
    pub async fn put_raw(&self, key: &str, ext: &str, bytes: &[u8]) -> std::io::Result<()> {
        let path = self.path_for_ext(key, ext);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = path.with_extension(format!("{ext}.tmp.{}", std::process::id()));
        tokio::fs::write(&tmp, bytes).await?;
        tokio::fs::rename(&tmp, &path).await?;
        Ok(())
    }

    /// Return the cached bytes for this key, or `None` on a miss.
    pub async fn get(&self, key: &str, output: OutputKind) -> std::io::Result<Option<Vec<u8>>> {
        self.get_raw(key, output.ext()).await
    }

    /// Store bytes for this key. Write is atomic (temp file + rename) so a concurrent
    /// `get` never sees a half-written artifact.
    pub async fn put(&self, key: &str, output: OutputKind, bytes: &[u8]) -> std::io::Result<()> {
        self.put_raw(key, output.ext(), bytes).await
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// Whether a render served from cache or hit the backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheStatus {
    Hit,
    Miss,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_deterministic() {
        let a = cache_key(DiagramFormat::D2, OutputKind::Svg, "a -> b");
        let b = cache_key(DiagramFormat::D2, OutputKind::Svg, "a -> b");
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn key_varies_on_every_input_field() {
        let base = cache_key(DiagramFormat::D2, OutputKind::Svg, "a -> b");
        assert_ne!(
            base,
            cache_key(DiagramFormat::GraphViz, OutputKind::Svg, "a -> b")
        );
        assert_ne!(
            base,
            cache_key(DiagramFormat::D2, OutputKind::Svg, "a -> c")
        );
    }

    #[test]
    fn key_has_no_field_boundary_collision() {
        // "d2" + "x -> y"  vs  "d2x" + " -> y" style ambiguity — the 0x1f delimiter
        // means moving a byte across the format/source boundary changes the key.
        let k1 = cache_key(DiagramFormat::D2, OutputKind::Svg, "svgFOO");
        let k2 = cache_key(DiagramFormat::D2, OutputKind::Svg, "FOO");
        assert_ne!(k1, k2);
    }

    #[tokio::test]
    async fn put_then_get_round_trips_and_miss_is_none() {
        let dir = std::env::temp_dir().join(format!("kr0ki-cache-test-{}", std::process::id()));
        let cache = FsCache::new(&dir);
        let key = cache_key(DiagramFormat::D2, OutputKind::Svg, "a -> b");

        assert_eq!(cache.get(&key, OutputKind::Svg).await.unwrap(), None);

        cache.put(&key, OutputKind::Svg, b"<svg/>").await.unwrap();
        assert_eq!(
            cache.get(&key, OutputKind::Svg).await.unwrap(),
            Some(b"<svg/>".to_vec())
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn png_round_trip_uses_png_extension() {
        let dir = std::env::temp_dir().join(format!("kr0ki-png-test-{}", std::process::id()));
        let cache = FsCache::new(&dir);
        let key = cache_key(DiagramFormat::PlantUml, OutputKind::Png, "a -> b");

        cache
            .put(&key, OutputKind::Png, b"\x89PNG\r\n")
            .await
            .unwrap();
        let path = cache.path_for_ext(&key, OutputKind::Png.ext());
        assert!(path.to_string_lossy().ends_with(".png"));
        assert_eq!(
            cache.get(&key, OutputKind::Png).await.unwrap(),
            Some(b"\x89PNG\r\n".to_vec())
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[test]
    fn model_key_is_deterministic_and_hex() {
        let a = model_cache_key("overview", "d2", "ab12", "");
        let b = model_cache_key("overview", "d2", "ab12", "");
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn model_key_varies_on_every_field() {
        let base = model_cache_key("overview", "d2", "ab12", "");
        assert_ne!(base, model_cache_key("sequence", "d2", "ab12", ""));
        assert_ne!(base, model_cache_key("overview", "mermaid", "ab12", ""));
        // Same view + notation, different commit content hash -> different key.
        assert_ne!(base, model_cache_key("overview", "d2", "cd34", ""));
    }

    #[test]
    fn model_key_changes_when_recognizer_rule_set_version_changes() {
        // A rule-set change (built-in or CRD extension) must invalidate every
        // diagram derived through the recognizer, even with an identical
        // content hash.
        let base = model_cache_key("overview", "d2", "ab12", "");
        let v1 = model_cache_key("overview", "d2", "ab12", "rules-v1");
        let v2 = model_cache_key("overview", "d2", "ab12", "rules-v2");
        assert_ne!(base, v1);
        assert_ne!(v1, v2);
    }

    #[test]
    fn model_key_differs_from_text_key_for_same_source() {
        // The model path keys on the snapshot hash, not the lowered text: two
        // snapshots with different content but identical lowered text must not
        // collide.
        let text = cache_key(DiagramFormat::D2, OutputKind::Svg, "a -> b");
        let model = model_cache_key("overview", "d2", "ab12", "");
        assert_ne!(text, model);
    }

    #[test]
    fn output_kind_from_param() {
        assert_eq!(OutputKind::from_param("svg"), Some(OutputKind::Svg));
        assert_eq!(OutputKind::from_param("SVG"), Some(OutputKind::Svg));
        assert_eq!(OutputKind::from_param("png"), Some(OutputKind::Png));
        assert_eq!(OutputKind::from_param("pdf"), None);
    }

    #[test]
    fn kubediagram_key_is_deterministic() {
        let a = kubediagram_cache_key("svg", b"apiVersion: v1\nkind: Pod");
        let b = kubediagram_cache_key("svg", b"apiVersion: v1\nkind: Pod");
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn kubediagram_key_varies_on_every_input_field() {
        let base = kubediagram_cache_key("svg", b"apiVersion: v1\nkind: Pod");
        assert_ne!(
            base,
            kubediagram_cache_key("dot_json", b"apiVersion: v1\nkind: Pod")
        );
        assert_ne!(
            base,
            kubediagram_cache_key("svg", b"apiVersion: v1\nkind: Service")
        );
    }

    #[tokio::test]
    async fn get_raw_put_raw_round_trip_and_miss_is_none() {
        let dir = std::env::temp_dir().join(format!("kr0ki-cache-raw-test-{}", std::process::id()));
        let cache = FsCache::new(&dir);
        let key = kubediagram_cache_key("dot_json", b"apiVersion: v1\nkind: Pod");

        assert_eq!(cache.get_raw(&key, "dot_json").await.unwrap(), None);

        cache
            .put_raw(&key, "dot_json", b"{\"nodes\":[]}")
            .await
            .unwrap();
        assert_eq!(
            cache.get_raw(&key, "dot_json").await.unwrap(),
            Some(b"{\"nodes\":[]}".to_vec())
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[test]
    fn png_key_differs_from_svg_key() {
        let svg = cache_key(
            DiagramFormat::GraphViz,
            OutputKind::Svg,
            "digraph { a -> b }",
        );
        let png = cache_key(
            DiagramFormat::GraphViz,
            OutputKind::Png,
            "digraph { a -> b }",
        );
        assert_ne!(
            svg, png,
            "same source with different output kind must have different cache keys"
        );
    }
}

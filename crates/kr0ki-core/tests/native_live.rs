//! Live tests of native rendering with the real `d2` and `dot`; no Kroki is involved.
//!
//! Ignored like the other live tests: `just test-live-native`, or
//!   KR0KI_D2_BIN=/path/to/d2 cargo test -p kr0ki-core --test native_live -- --ignored
//! Unset variables mean `d2` / `dot` from `PATH`. Run it with a d2 older than 0.10 too: the
//! two are confined in different ways.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use kr0ki_core::{
    cache::{FsCache, OutputKind},
    format::DiagramFormat,
    native_render::{NativeConfig, NativeFirstBackend},
    render::{HttpKrokiBackend, RenderBackend, RenderError},
    RenderService,
};

/// Nothing listens there, so any success is native.
async fn backend() -> NativeFirstBackend {
    let b = NativeFirstBackend::discover(
        &NativeConfig::from_env(),
        HttpKrokiBackend::new("http://127.0.0.1:1"),
    )
    .await;
    assert_eq!(b.native().len(), 2, "need both d2 and dot: {b:?}");
    for r in b.native() {
        eprintln!("{:?} = {} ({})", r.format, r.program.display(), r.version);
    }
    b
}

/// A directory next to the renderer's working directory, holding files it must not read.
struct Secrets(PathBuf);

const MARKER: &str = "kr0kitopsecret";

impl Secrets {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("kr0ki-secret-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("s.d2"), format!("{MARKER}: {MARKER}\n")).unwrap();
        std::fs::write(
            dir.join("s.svg"),
            // The marker sits on a 3-byte boundary, so its base64 form is fixed (see `leaks`).
            format!("<?xml version=\"1.0\"?>
<svg width=\"77pt\" height=\"33pt\" xmlns=\"http://www.w3.org/2000/svg\"><title>{MARKER}</title></svg>
"),
        )
        .unwrap();
        std::fs::write(
            dir.join("s.eps"),
            format!("%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 0 0 77 33\n% {MARKER}\n"),
        )
        .unwrap();
        Self(dir)
    }
    fn abs(&self, file: &str) -> String {
        self.0.join(file).display().to_string()
    }
    /// The path as seen from the renderer's working directory, a sibling of this one.
    fn rel(&self, file: &str) -> String {
        format!(
            "../{}/{file}",
            self.0.file_name().unwrap().to_str().unwrap()
        )
    }
}

impl Drop for Secrets {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The marker as text, or in base64 as d2 inlines `s.svg`.
fn leaks(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    text.contains(MARKER) || text.contains("a3Iwa2l0b3BzZWNy")
}

/// The program as anyone would run it, from a sibling directory: the control that shows each
/// hole is real, so that a "no leak" below means something.
fn unprotected(program: &std::path::Path, args: &[&str], source: &str, cwd: &str) -> Vec<u8> {
    let cwd = std::env::temp_dir().join(format!("{cwd}-{}", std::process::id()));
    std::fs::create_dir_all(&cwd).unwrap();
    let mut child = Command::new(program)
        .args(args)
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap().stdout;
    let _ = std::fs::remove_dir_all(cwd);
    out
}

#[tokio::test]
#[ignore = "needs the d2 and dot programs (KR0KI_D2_BIN, KR0KI_DOT_BIN or PATH)"]
async fn d2_and_graphviz_render_to_svg_and_png_with_no_kroki() {
    let dir = std::env::temp_dir().join(format!("kr0ki-native-live-{}", std::process::id()));
    let svc = RenderService::new(backend().await, FsCache::new(&dir));
    for (format, source) in [
        (
            DiagramFormat::D2,
            include_str!("../../../templates/kr0ki-render-flow.d2"),
        ),
        (
            DiagramFormat::D2,
            include_str!("../../../templates/b00t-stack-orchestration.d2"),
        ),
        (DiagramFormat::GraphViz, "digraph { a -> b [label=\"é\"] }"),
    ] {
        let svg = svc.render(format, OutputKind::Svg, source).await.unwrap();
        assert!(
            String::from_utf8_lossy(&svg.bytes).contains("<svg"),
            "{format:?}"
        );
        let png = svc.render(format, OutputKind::Png, source).await.unwrap();
        assert!(png.bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "{format:?}");
    }
    let err = svc
        .backend()
        .render(DiagramFormat::PlantUml, OutputKind::Svg, "a -> b")
        .await
        .unwrap_err();
    assert!(matches!(err, RenderError::Unavailable(_)), "{err:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
#[ignore = "needs the d2 and dot programs (KR0KI_D2_BIN, KR0KI_DOT_BIN or PATH)"]
async fn a_syntax_error_is_bad_source_with_the_programs_own_message() {
    let b = backend().await;
    for (format, source) in [
        (DiagramFormat::D2, "a: {"),
        (DiagramFormat::GraphViz, "digraph {"),
    ] {
        match b.render(format, OutputKind::Svg, source).await {
            Err(RenderError::BadSource { body, .. }) => {
                eprintln!("{format:?}: {body}");
                assert!(!body.is_empty());
            }
            other => panic!("{format:?}: {other:?}"),
        }
    }
}

#[tokio::test]
#[ignore = "needs the d2 and dot programs (KR0KI_D2_BIN, KR0KI_DOT_BIN or PATH)"]
async fn d2_source_cannot_read_a_file() {
    let b = backend().await;
    let d2 = &b
        .native()
        .iter()
        .find(|r| r.format == DiagramFormat::D2)
        .unwrap()
        .program;
    let s = Secrets::new("d2");

    for source in [
        format!("x: @{}", s.rel("s")),
        format!("...@{}", s.rel("s")),
        format!("x: @\"{}\"", s.abs("s.d2")),
        format!("...@\"{}\"", s.abs("s.d2")),
        format!("x: {{icon: {}}}", s.abs("s.svg")),
        format!("x: {{shape: image; icon: {}}}", s.rel("s.svg")),
        // Spelled so that a text check cannot recognise the attribute or the path.
        format!("x: {{i\\con: {}}}", s.abs("s.svg")),
        format!(
            "vars: {{p: {}}}\nx: {{i\\con: ${{p}}}}",
            s.abs("s.svg").replace('/', "\\/")
        ),
    ] {
        let control = unprotected(d2, &["--bundle=false", "-", "-"], &source, "kr0ki-ctl-d2");
        assert!(
            leaks(&control),
            "control did not leak, fix the test: {source}"
        );
        match b.render(DiagramFormat::D2, OutputKind::Svg, &source).await {
            Err(RenderError::BadSource { body, .. }) => {
                eprintln!("refused {source:?}: {body}");
                assert!(!leaks(body.as_bytes()), "{source}: {body}");
            }
            other => panic!("{source}: {other:?}"),
        }
    }
}

#[tokio::test]
#[ignore = "needs the d2 and dot programs (KR0KI_D2_BIN, KR0KI_DOT_BIN or PATH)"]
async fn a_remote_d2_icon_is_never_fetched() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/i.png", listener.local_addr().unwrap());
    let b = backend().await;
    // New d2 leaves a link, old d2 is not given the source; neither connects.
    match b
        .render(
            DiagramFormat::D2,
            OutputKind::Svg,
            &format!("x: {{icon: {url}}}"),
        )
        .await
    {
        Ok(svg) => assert!(String::from_utf8_lossy(&svg).contains(&url)),
        Err(e) => assert!(matches!(e, RenderError::BadSource { .. }), "{e:?}"),
    }
    let connected =
        tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept()).await;
    assert!(connected.is_err(), "d2 fetched the icon");
}

#[tokio::test]
#[ignore = "needs the d2 and dot programs (KR0KI_D2_BIN, KR0KI_DOT_BIN or PATH)"]
async fn dot_source_cannot_read_a_file() {
    let b = backend().await;
    let dot = &b
        .native()
        .iter()
        .find(|r| r.format == DiagramFormat::GraphViz)
        .unwrap()
        .program;
    let s = Secrets::new("dot");
    let (svg, eps) = (s.abs("s.svg"), s.abs("s.eps"));

    for source in [
        format!("digraph {{ a [image=\"{svg}\"] }}"),
        format!("digraph {{ a [image=\"{}\"] }}", s.rel("s.svg")),
        format!("digraph {{ a [shape=custom, shapefile=\"{svg}\"] }}"),
        format!("digraph {{ a [shape=epsf, shapefile=\"{eps}\"] }}"),
        format!(
            "digraph {{ imagepath=\"{}\"; a [image=\"s.svg\"] }}",
            s.0.display()
        ),
        format!("digraph {{ a [label=<<TABLE><TR><TD><IMG SRC=\"{svg}\"/></TD></TR></TABLE>>] }}"),
        format!(
            "digraph {{ fontpath=\"{}\"; a [fontname=\"{svg}\"] }}",
            s.0.display()
        ),
    ] {
        // dot never copies a file into SVG, it links it after opening it to learn its size.
        // So "was it opened?" shows as "does the output depend on whether the file exists?".
        let missing = source.replace("kr0ki-secret", "kr0ki-absent");
        let control = |src: &str| unprotected(dot, &["-Tsvg"], src, "kr0ki-ctl-dot");
        if !source.contains("fontpath") {
            assert_ne!(
                strip(&control(&source)),
                strip(&control(&missing)),
                "control did not open the file, fix the test: {source}"
            );
        }
        let render = |src: String| {
            let b = &b;
            async move {
                match b
                    .render(DiagramFormat::GraphViz, OutputKind::Svg, &src)
                    .await
                {
                    Ok(svg) => svg,
                    Err(RenderError::BadSource { .. }) => b"refused".to_vec(),
                    Err(e) => panic!("{src}: {e:?}"),
                }
            }
        };
        let got = render(source.clone()).await;
        eprintln!("{source}: {} bytes", got.len());
        assert!(!leaks(&got), "{source}");
        assert!(
            !String::from_utf8_lossy(&got).contains("<image"),
            "{source}"
        );
        assert_eq!(strip(&got), strip(&render(missing).await), "{source}");
    }
}

/// The two sources differ only in this directory name, which the SVG may repeat.
fn strip(svg: &[u8]) -> String {
    String::from_utf8_lossy(svg).replace("kr0ki-absent", "kr0ki-secret")
}

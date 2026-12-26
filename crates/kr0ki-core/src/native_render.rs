//! Native rendering: D2 and Graphviz as child processes, without the Kroki (JVM) hop.
//!
//! Kroki draws these two formats by running `d2` (Go) and `dot` (C) itself, so kr0ki can run
//! the same programs. [`NativeFirstBackend`] does that when the program is installed and hands
//! every other format to [`HttpKrokiBackend`]. PNG is refused as `BadSource`, exactly as Kroki
//! refuses it for D2, so `RenderService` flattens the SVG it already knows how to flatten.
//!
//! # The source is untrusted
//!
//! The text is LLM-written, so a diagram must not be able to read a file, reach the network or
//! hold a process:
//!
//! - argument list only, never a shell; the source goes in on stdin;
//! - cleared environment (so no `PATH`: `d2` cannot find `d2plugin-*` programs to run) and a
//!   fresh empty working directory;
//! - a time limit that kills the child, a cap on output size, a cap on concurrent children;
//! - on Linux, a cap on the child's memory, set before it gets the source;
//! - **d2 >= 0.10**: `--allow-local-files=false` makes d2 itself deny imports and local icons;
//! - **older d2** has no such switch. An empty working directory does not help: `@../x`,
//!   `@/abs/x` and `icon: /etc/passwd` are all read, the last one even with `--bundle=false`.
//!   Such source is refused, see [`unconfined_d2_refusal`];
//! - **`--bundle=false`**: remote icons stay links in the SVG, d2 never fetches them;
//! - **dot**: `SERVER_NAME` in the environment is Graphviz's documented "running as a web
//!   application" switch: with it (and no `GV_FILE_PATH`) `image`, `shapefile`, `imagepath` and
//!   `<IMG SRC>` open nothing. `dot` has no way to fetch a URL.
//!
//! This is not an OS sandbox: a memory-safety bug in `dot` would run with the server's rights.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::cache::OutputKind;
use crate::format::DiagramFormat;
use crate::render::{HttpKrokiBackend, RenderBackend, RenderError};

/// Bump when the way the programs are invoked changes the bytes they produce: it is part of
/// the cache key (see [`crate::cache::renderer_key`]).
const RECIPE: &str = "native/1";

/// Enough of stderr to explain a syntax error.
const STDERR_CAP: u64 = 2000;

/// What one child process may consume.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    pub output_bytes: u64,
    /// Linux only: `RLIMIT_DATA`, the private writable memory of the process. Not `RLIMIT_AS`:
    /// d2 is a Go program, which reserves 1.3 GB of addresses to use 40 MB, so a limit it can
    /// live with is above what the container has.
    pub memory_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            // Below the 30 s the HTTP backend allows Kroki.
            timeout: Duration::from_secs(20),
            output_bytes: 16 * 1024 * 1024,
            // d2 with 900 nodes takes 111 MiB, with 1.5 MB of Markdown 138; dot with 200 nodes
            // takes 18, and with 3000 it reaches the time limit at 116. Together with
            // `flatten::MAX_RASTER_BYTES` this has to fit in the container.
            memory_bytes: 160 * 1024 * 1024,
        }
    }
}

/// Which programs to use (`KR0KI_NATIVE_RENDER`, `KR0KI_D2_BIN`, `KR0KI_DOT_BIN`).
#[derive(Debug, Clone, Default)]
pub struct NativeConfig {
    pub disabled: bool,
    /// `None`: look for `d2` on `PATH`.
    pub d2: Option<PathBuf>,
    /// `None`: look for `dot` on `PATH`.
    pub dot: Option<PathBuf>,
}

impl NativeConfig {
    pub fn from_env() -> Self {
        Self::from_vars(|name| std::env::var_os(name))
    }

    fn from_vars(get: impl Fn(&str) -> Option<OsString>) -> Self {
        let set = |name: &str| get(name).filter(|v| !v.to_string_lossy().trim().is_empty());
        Self {
            disabled: set("KR0KI_NATIVE_RENDER").is_some_and(|v| {
                matches!(
                    v.to_string_lossy().trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off" | "no"
                )
            }),
            d2: set("KR0KI_D2_BIN").map(PathBuf::from),
            dot: set("KR0KI_DOT_BIN").map(PathBuf::from),
        }
    }
}

/// One installed program that draws one format.
#[derive(Debug, Clone)]
pub struct NativeRenderer {
    pub format: DiagramFormat,
    pub program: PathBuf,
    /// What the program says about its own version, on one line.
    pub version: String,
    args: Vec<&'static str>,
    env: Vec<(&'static str, &'static str)>,
    /// The program itself denies the source access to local files.
    confined: bool,
    limits: Limits,
    /// `RECIPE` + version: the renderer's part of the cache key.
    id: String,
}

impl NativeRenderer {
    async fn d2(program: PathBuf) -> Result<Self, String> {
        let version = probe(&program, &["--version"]).await?;
        let confined = probe(&program, &["--help"])
            .await?
            .contains("--allow-local-files");
        let mut args = vec!["--bundle=false"];
        if confined {
            args.push("--allow-local-files=false");
        } else {
            tracing::warn!(
                program = %program.display(), %version,
                "this d2 cannot deny file access (needs 0.10 or newer): source with imports or icons is refused"
            );
        }
        args.extend(["-", "-"]);
        let mut d2 = Self::new(DiagramFormat::D2, program, &version, args, vec![], confined);
        // Collect garbage earlier: 300 nodes with 600 labelled edges take 130 MiB so, and else 150.
        d2.env.push(("GOGC", "40"));
        if !confined {
            // Its layout runs in a JavaScript engine: 256 MiB for 900 nodes. Not what the
            // container ships, so the default's arithmetic does not apply.
            d2.limits.memory_bytes = 512 * 1024 * 1024;
        }
        d2.checked("a -> b").await
    }

    async fn dot(program: PathBuf) -> Result<Self, String> {
        let version = probe(&program, &["-V"]).await?;
        Self::new(
            DiagramFormat::GraphViz,
            program,
            &version,
            vec!["-Tsvg"],
            vec![("SERVER_NAME", "kr0ki")],
            true,
        )
        .checked("digraph { a -> b }")
        .await
    }

    fn new(
        format: DiagramFormat,
        program: PathBuf,
        version: &str,
        args: Vec<&'static str>,
        env: Vec<(&'static str, &'static str)>,
        confined: bool,
    ) -> Self {
        let version = version.lines().next().unwrap_or_default().trim().to_owned();
        Self {
            id: format!("{RECIPE} {} {version}", format.kroki_slug()),
            format,
            program,
            version,
            args,
            env,
            confined,
            limits: Limits::default(),
        }
    }

    /// Only a program that really draws is worth advertising (e.g. `dot -V` works without its
    /// layout plugins, a render does not).
    async fn checked(self, sample: &str) -> Result<Self, String> {
        match self.render(sample).await {
            Ok(_) => Ok(self),
            Err(e) => Err(format!("a test render failed: {e}")),
        }
    }

    async fn render(&self, source: &str) -> Result<Vec<u8>, RenderError> {
        let slug = self.format.kroki_slug();
        if self.format == DiagramFormat::D2 && !self.confined {
            if let Some(what) = unconfined_d2_refusal(source) {
                return Err(bad_source(refusal_message(what, &self.version)));
            }
        }
        let done = run(&self.program, &self.args, &self.env, source, self.limits)
            .await
            .map_err(|e| match e {
                RunError::Io(e) => RenderError::Unavailable(format!("native {slug} renderer: {e}")),
                // The limits are generous for a real diagram, and a retry would hit them again.
                RunError::Timeout => bad_source(format!(
                    "{slug} took longer than {:?} and was stopped; make the diagram smaller",
                    self.limits.timeout
                )),
                RunError::TooLarge => bad_source(format!(
                    "{slug} produced more than {} bytes of SVG; make the diagram smaller",
                    self.limits.output_bytes
                )),
            })?;
        let starved = ["out of memory", "cannot allocate memory"];
        if !done.status.success() && starved.iter().any(|s| done.stderr.contains(s)) {
            return Err(bad_source(format!(
                "{slug} needed more than {} bytes of memory; make the diagram smaller",
                self.limits.memory_bytes
            )));
        }
        match done.status.code() {
            Some(0) if !done.stdout.is_empty() => {}
            Some(0) => return Err(bad_source(format!("{slug} drew nothing: {}", done.stderr))),
            Some(_) => return Err(bad_source(done.stderr)),
            None => {
                return Err(RenderError::Unavailable(format!(
                    "native {slug} renderer died ({}): {}",
                    done.status, done.stderr
                )))
            }
        }
        // Second line of defence for `unconfined_d2_refusal`: d2 inlines a local file as a
        // `data:` image and nothing else, so an icon key that slipped past the text check
        // (an escape, a substitution) still cannot get a file's content out.
        if self.format == DiagramFormat::D2
            && !self.confined
            && contains(&done.stdout, b"<image href=\"data:")
        {
            return Err(bad_source(refusal_message("an icon", &self.version)));
        }
        Ok(done.stdout)
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn bad_source(body: impl Into<String>) -> RenderError {
    RenderError::BadSource {
        status: 400,
        body: body.into(),
    }
}

fn refusal_message(what: &str, version: &str) -> String {
    format!(
        "this D2 source uses {what}, which the installed d2 ({version}) could use to read files \
         on the server; it needs d2 0.10 or newer"
    )
}

/// What in `source` could make a d2 without `--allow-local-files` open a file, if anything.
///
/// Deliberately coarse; it also refuses some harmless text, which is why newer d2 does not go
/// through it.
/// - An import is a raw `@` at the start of a value or after `...`, so the character before it
///   is a delimiter or a space, never a letter or digit (`user@host` stays fine).
/// - A local image needs an `icon` attribute, or a raw `<image` tag in a Markdown block.
fn unconfined_d2_refusal(source: &str) -> Option<&'static str> {
    let bytes = source.as_bytes();
    let import = bytes
        .iter()
        .enumerate()
        .any(|(i, b)| *b == b'@' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()));
    if import {
        return Some("an import (`@`)");
    }
    let lower = source.to_ascii_lowercase();
    let icon = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "icon");
    (icon || lower.contains("<image")).then_some("an icon")
}

/// Renders D2 and Graphviz natively when their programs are installed, everything else (and
/// those two otherwise) through Kroki.
#[derive(Debug, Clone)]
pub struct NativeFirstBackend {
    native: Vec<NativeRenderer>,
    kroki: HttpKrokiBackend,
    /// Kroki used to bound this in its own process; here the children share kr0ki's CPUs.
    slots: Arc<Semaphore>,
}

impl NativeFirstBackend {
    fn new(native: Vec<NativeRenderer>, kroki: HttpKrokiBackend) -> Self {
        let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
        Self {
            native,
            kroki,
            slots: Arc::new(Semaphore::new(cpus)),
        }
    }

    /// Native rendering off.
    pub fn kroki_only(kroki: HttpKrokiBackend) -> Self {
        Self::new(Vec::new(), kroki)
    }

    /// Find the programs once, at startup. A missing or broken program is not an error: its
    /// format goes to Kroki.
    pub async fn discover(config: &NativeConfig, kroki: HttpKrokiBackend) -> Self {
        let mut native = Vec::new();
        if config.disabled {
            tracing::info!("native rendering is off (KR0KI_NATIVE_RENDER)");
            return Self::kroki_only(kroki);
        }
        if let Some(program) = locate(config.d2.as_deref(), "d2") {
            keep(&mut native, "d2", NativeRenderer::d2(program).await);
        }
        if let Some(program) = locate(config.dot.as_deref(), "dot") {
            keep(&mut native, "graphviz", NativeRenderer::dot(program).await);
        }
        Self::new(native, kroki)
    }

    /// The formats drawn without Kroki.
    pub fn native(&self) -> &[NativeRenderer] {
        &self.native
    }

    fn native_for(&self, format: DiagramFormat) -> Option<&NativeRenderer> {
        self.native.iter().find(|r| r.format == format)
    }
}

fn keep(native: &mut Vec<NativeRenderer>, slug: &str, found: Result<NativeRenderer, String>) {
    match found {
        Ok(r) => {
            tracing::info!(format = slug, program = %r.program.display(), version = %r.version, "native renderer");
            native.push(r);
        }
        Err(e) => tracing::warn!(
            format = slug,
            "native renderer is unusable, falling back to Kroki: {e}"
        ),
    }
}

/// The configured path, else the first match on `PATH`. Absolute, because the child runs in
/// another directory; relative `PATH` entries are ignored for the same reason.
fn locate(configured: Option<&Path>, name: &str) -> Option<PathBuf> {
    if let Some(path) = configured {
        return std::path::absolute(path).ok();
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

impl RenderBackend for NativeFirstBackend {
    async fn render(
        &self,
        format: DiagramFormat,
        output: OutputKind,
        source: &str,
    ) -> Result<Vec<u8>, RenderError> {
        let slug = format.kroki_slug();
        let Some(native) = self.native_for(format) else {
            return self
                .kroki
                .render(format, output, source)
                .await
                .map_err(|e| match e {
                    RenderError::Unavailable(msg) => RenderError::Unavailable(format!(
                        "`{slug}` is rendered by the Kroki backend (KR0KI_BACKEND_URL), which failed: {msg}"
                    )),
                    other => other,
                });
        };
        if output == OutputKind::Png {
            // Same answer as Kroki gives for d2: the caller flattens our SVG instead.
            return Err(bad_source(format!("the native {slug} renderer draws SVG")));
        }
        let _slot = self
            .slots
            .acquire()
            .await
            .map_err(|e| RenderError::Unavailable(e.to_string()))?;
        native.render(source).await
    }

    fn describe_endpoint(&self) -> Option<&str> {
        self.kroki.describe_endpoint()
    }

    fn renderer_id(&self, format: DiagramFormat) -> Option<&str> {
        self.native_for(format).map(|r| r.id.as_str())
    }
}

#[derive(Debug)]
enum RunError {
    Io(std::io::Error),
    Timeout,
    TooLarge,
}

struct Finished {
    status: ExitStatus,
    stdout: Vec<u8>,
    /// The first [`STDERR_CAP`] bytes.
    stderr: String,
}

/// First output (stdout, else stderr: `dot -V` uses the latter) of an informational flag.
async fn probe(program: &Path, args: &[&str]) -> Result<String, String> {
    match run(program, args, &[], "", Limits::default()).await {
        Ok(done) if done.status.success() => {
            let out = String::from_utf8_lossy(&done.stdout).trim().to_owned();
            Ok(if out.is_empty() { done.stderr } else { out })
        }
        Ok(done) => Err(format!("{args:?}: {}: {}", done.status, done.stderr)),
        Err(RunError::Io(e)) => Err(format!("{}: {e}", program.display())),
        Err(e) => Err(format!("{args:?}: {e:?}")),
    }
}

async fn run(
    program: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    source: &str,
    limits: Limits,
) -> Result<Finished, RunError> {
    // Declared before the child so it is removed after the child is killed.
    let dir = EmptyDir::create().map_err(RunError::Io)?;
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .envs(env.iter().copied())
        .current_dir(&dir.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Every early return below, and a caller that goes away, kills the child.
        .kill_on_drop(true)
        .spawn()
        .map_err(RunError::Io)?;
    // From here, not in the child before it starts the program: that takes unsafe code. The
    // child cannot use the head start, it has not been given the source yet.
    #[cfg(target_os = "linux")]
    limit_memory(&child, limits.memory_bytes).map_err(RunError::Io)?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");

    let work = async {
        let feed = async move {
            // A child that rejects the source early closes the pipe; its exit status says why.
            let _ = stdin.write_all(source.as_bytes()).await;
            Ok(())
        };
        let read_out = async {
            let mut buf = Vec::new();
            stdout
                .take(limits.output_bytes + 1)
                .read_to_end(&mut buf)
                .await
                .map_err(RunError::Io)?;
            if buf.len() as u64 > limits.output_bytes {
                return Err(RunError::TooLarge);
            }
            Ok(buf)
        };
        let read_err = async {
            let mut buf = Vec::new();
            (&mut stderr)
                .take(STDERR_CAP)
                .read_to_end(&mut buf)
                .await
                .map_err(RunError::Io)?;
            // Keep draining, or a chatty child blocks on a full pipe.
            tokio::io::copy(&mut stderr, &mut tokio::io::sink())
                .await
                .map_err(RunError::Io)?;
            Ok(String::from_utf8_lossy(&buf).trim().to_owned())
        };
        let ((), stdout, stderr) = tokio::try_join!(feed, read_out, read_err)?;
        let status = child.wait().await.map_err(RunError::Io)?;
        Ok(Finished {
            status,
            stdout,
            stderr,
        })
    };
    tokio::time::timeout(limits.timeout, work)
        .await
        .unwrap_or(Err(RunError::Timeout))
}

#[cfg(target_os = "linux")]
fn limit_memory(child: &tokio::process::Child, bytes: u64) -> std::io::Result<()> {
    use rustix::process::{prlimit, Pid, Resource, Rlimit};

    // `prlimit` takes no pid to mean this process, the server: never pass it on.
    let pid = child.id().and_then(|id| Pid::from_raw(id.try_into().ok()?));
    let Some(pid) = pid else {
        return Err(std::io::Error::other("the child has no process id"));
    };
    let limit = Rlimit {
        current: Some(bytes),
        maximum: Some(bytes),
    };
    prlimit(Some(pid), Resource::Data, limit)?;
    Ok(())
}

/// A new empty directory, removed on drop.
struct EmptyDir(PathBuf);

impl EmptyDir {
    fn create() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // The clock keeps names apart across restarts: in a container the pid is always 1.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "kr0ki-native-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // `create_dir` fails on anything that already exists, symlinks included.
        std::fs::create_dir(&path).map_err(|e| {
            std::io::Error::new(e.kind(), format!("working directory {path:?}: {e}"))
        })?;
        Ok(Self(path))
    }
}

impl Drop for EmptyDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// `/bin/sh` as a stand-in renderer. The *test* passes a script as an argument; the module
    /// itself never does.
    fn sh(script: &'static str) -> NativeRenderer {
        NativeRenderer::new(
            DiagramFormat::GraphViz,
            "/bin/sh".into(),
            "sh 1.0",
            vec!["-c", script],
            vec![],
            true,
        )
    }

    fn backend(native: Vec<NativeRenderer>) -> NativeFirstBackend {
        NativeFirstBackend::new(native, HttpKrokiBackend::new("http://127.0.0.1:1"))
    }

    fn body(e: RenderError) -> String {
        match e {
            RenderError::BadSource { body, .. } => body,
            other => panic!("expected BadSource, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_source_goes_in_on_stdin_and_the_svg_comes_back_on_stdout() {
        // Larger than a pipe buffer both ways: writing and reading must be concurrent.
        let source = "x".repeat(1 << 20);
        let out = sh("exec /bin/cat").render(&source).await.unwrap();
        assert_eq!(out, source.as_bytes());
    }

    #[tokio::test]
    async fn the_child_sees_an_empty_directory_and_none_of_our_environment() {
        let out = sh("echo cwd=$(pwd) files=$(/bin/ls -A | /usr/bin/wc -l) home=[$HOME]")
            .render("")
            .await
            .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("files=0 home=[]"), "{out}");
        let dir = out
            .strip_prefix("cwd=")
            .and_then(|s| s.split(' ').next())
            .unwrap();
        assert!(dir.contains("kr0ki-native-"), "{out}");
        assert!(!Path::new(dir).exists(), "{dir} was not removed");
    }

    #[tokio::test]
    async fn a_child_that_never_ends_is_killed() {
        let pid_file =
            std::env::temp_dir().join(format!("kr0ki-native-pid-{}", std::process::id()));
        let mut r = sh("read f; echo $$ > $f; exec /bin/sleep 60");
        r.limits.timeout = Duration::from_millis(500);
        let started = std::time::Instant::now();
        let err = r
            .render(&format!("{}\n", pid_file.display()))
            .await
            .unwrap_err();
        assert!(body(err).contains("took longer than"));
        assert!(started.elapsed() < Duration::from_secs(10));

        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let _ = std::fs::remove_file(&pid_file);
        // Gone, or a zombie the runtime is about to reap: `cmdline` is empty for both.
        let cmdline = format!("/proc/{}/cmdline", pid.trim());
        for _ in 0..50 {
            if std::fs::read(&cmdline).unwrap_or_default().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("child {} is still running", pid.trim());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_child_has_a_memory_limit_before_it_sees_the_source() {
        let out = sh("read f; exec /bin/grep 'Max data size' /proc/self/limits")
            .render("go\n")
            .await
            .unwrap();
        let out = String::from_utf8(out).unwrap();
        let bytes = (160 * 1024 * 1024).to_string();
        // Soft and hard: the child cannot raise it again.
        assert_eq!(out.matches(&bytes).count(), 2, "{out}");
    }

    #[tokio::test]
    async fn running_out_of_memory_is_the_diagrams_fault() {
        // dot says so and dies of a signal, d2 (a Go program) prints its stacks and exits.
        for script in [
            "echo 'out of memory' >&2; kill -SEGV $$",
            "echo 'fatal error: runtime: out of memory' >&2; exit 2",
            "echo 'fatal error: runtime: cannot allocate memory' >&2; exit 2",
        ] {
            let err = body(sh(script).render("").await.unwrap_err());
            assert!(err.contains("make the diagram smaller"), "{err}");
        }
    }

    #[tokio::test]
    async fn output_over_the_cap_is_refused_without_reading_all_of_it() {
        let mut r = sh("while :; do echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done");
        r.limits.output_bytes = 1000;
        assert!(body(r.render("").await.unwrap_err()).contains("more than 1000 bytes"));
    }

    #[tokio::test]
    async fn a_failing_program_reports_its_stderr_capped() {
        let err = sh("echo 'syntax error in line 1' >&2; exit 1")
            .render("")
            .await
            .unwrap_err();
        assert_eq!(body(err), "syntax error in line 1");

        let err = sh(
            "i=0; while [ $i -lt 20000 ]; do echo eeeeeeeeeeeeeee >&2; i=$((i+1)); done; exit 1",
        )
        .render("")
        .await
        .unwrap_err();
        assert!(body(err).len() as u64 <= STDERR_CAP);

        let err = sh("exit 0").render("").await.unwrap_err();
        assert!(body(err).contains("drew nothing"));

        let err = sh("kill -SEGV $$").render("").await.unwrap_err();
        assert!(matches!(err, RenderError::Unavailable(_)), "{err:?}");
    }

    #[tokio::test]
    async fn only_formats_with_a_native_renderer_skip_kroki_and_the_error_says_so() {
        let b = backend(vec![sh("echo '<svg/>'")]);
        let svg = b
            .render(DiagramFormat::GraphViz, OutputKind::Svg, "x")
            .await
            .unwrap();
        assert_eq!(svg, b"<svg/>\n");
        assert_eq!(b.describe_endpoint(), Some("http://127.0.0.1:1"));

        let err = b
            .render(DiagramFormat::PlantUml, OutputKind::Svg, "x")
            .await
            .unwrap_err();
        let RenderError::Unavailable(msg) = err else {
            panic!("{err:?}")
        };
        assert!(
            msg.contains("`plantuml`") && msg.contains("KR0KI_BACKEND_URL"),
            "{msg}"
        );
    }

    #[tokio::test]
    async fn png_is_left_to_the_service_which_flattens_the_native_svg() {
        let svg = "echo '<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\"><rect width=\"9\" height=\"9\"/></svg>'";
        let dir = std::env::temp_dir().join(format!("kr0ki-native-png-{}", std::process::id()));
        let svc = crate::RenderService::new(
            backend(vec![sh(svg)]),
            crate::cache::FsCache::new(dir.clone()),
        );
        let r = svc
            .render(DiagramFormat::GraphViz, OutputKind::Png, "x")
            .await
            .unwrap();
        assert!(r.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_renderer_id_names_the_version_only_for_native_formats() {
        let b = backend(vec![sh("")]);
        assert_eq!(
            b.renderer_id(DiagramFormat::GraphViz),
            Some("native/1 graphviz sh 1.0")
        );
        assert_eq!(b.renderer_id(DiagramFormat::PlantUml), None);
    }

    #[test]
    fn configuration_is_on_by_default_and_blank_values_count_as_unset() {
        let with = |pairs: &'static [(&'static str, &'static str)]| {
            NativeConfig::from_vars(|name| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| OsString::from(v))
            })
        };
        let c = with(&[("KR0KI_D2_BIN", " "), ("KR0KI_DOT_BIN", "/opt/dot")]);
        assert!(!c.disabled);
        assert_eq!(c.d2, None);
        assert_eq!(c.dot, Some("/opt/dot".into()));
        assert!(with(&[("KR0KI_NATIVE_RENDER", "off")]).disabled);
        assert!(with(&[("KR0KI_NATIVE_RENDER", "0")]).disabled);
        assert!(!with(&[("KR0KI_NATIVE_RENDER", "1")]).disabled);
    }

    #[tokio::test]
    async fn a_missing_program_or_the_off_switch_leaves_the_format_to_kroki() {
        let kroki = || HttpKrokiBackend::new("http://127.0.0.1:1");
        let missing = NativeConfig {
            disabled: false,
            d2: Some("/nonexistent/d2".into()),
            // Runs, but does not draw.
            dot: Some("/bin/true".into()),
        };
        assert!(NativeFirstBackend::discover(&missing, kroki())
            .await
            .native()
            .is_empty());
        let off = NativeConfig {
            disabled: true,
            ..Default::default()
        };
        assert!(NativeFirstBackend::discover(&off, kroki())
            .await
            .native()
            .is_empty());
    }

    #[test]
    fn an_old_d2_is_not_given_source_that_could_open_a_file() {
        for bad in [
            "x: @../secret",
            "x: @/etc/secret",
            "x: @\"../secret.d2\"",
            "...@../secret",
            "x: {...@../secret}",
            "x: [@../secret; @b]",
            "x: [a\n@../secret]",
            "x:@secret",
            "@secret",
            "x: {icon: /etc/passwd}",
            "x.ICON: /etc/passwd",
            "x: {\"icon\": ../secret.png}",
            "x: |md <image href=\"/etc/passwd\"/> |",
        ] {
            assert!(unconfined_d2_refusal(bad).is_some(), "{bad}");
        }
        for good in [
            "a -> b: user@example.com",
            "silicon -> iconic: 1 < 2",
            "a: {shape: cylinder; style.fill: \"#fff\"}",
        ] {
            assert_eq!(unconfined_d2_refusal(good), None, "{good}");
        }
    }
}

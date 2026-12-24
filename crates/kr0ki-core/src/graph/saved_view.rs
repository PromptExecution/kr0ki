use crate::graph::types::{Ask, Iri, Select};
use std::path::PathBuf;

const MAX_VIEW_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GraphView {
    pub id: String,
    pub name: String,
    pub query: String,
    #[serde(default)]
    pub graphs: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ViewError {
    #[error("invalid view id: {0}")]
    InvalidId(String),
    #[error("invalid view name: {0}")]
    InvalidName(String),
    #[error("invalid view query: {0}")]
    InvalidQuery(String),
    #[error("invalid graph IRI: {0}")]
    InvalidGraph(String),
    #[error("corrupt view file: {0}")]
    Corrupt(String),
    #[error("io error: {0}")]
    Io(String),
}

pub fn is_valid_view_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    for b in bytes.iter().skip(1) {
        if !b.is_ascii_lowercase() && !b.is_ascii_digit() && *b != b'-' {
            return false;
        }
    }
    true
}

fn validate_view(v: &GraphView) -> Result<(), ViewError> {
    if !is_valid_view_id(&v.id) {
        return Err(ViewError::InvalidId(v.id.clone()));
    }
    let trimmed = v.name.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err(ViewError::InvalidName(v.name.clone()));
    }
    if Select::parse(&v.query).is_err() && Ask::parse(&v.query).is_err() {
        return Err(ViewError::InvalidQuery(v.query.clone()));
    }
    for g in &v.graphs {
        if Iri::new(g).is_err() {
            return Err(ViewError::InvalidGraph(g.clone()));
        }
    }
    Ok(())
}

pub struct ViewStore {
    dir: PathBuf,
}

impl ViewStore {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, ViewError> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(|e| ViewError::Io(e.to_string()))?;
        Ok(Self { dir })
    }

    fn path_for(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn put(&self, v: &GraphView) -> Result<(), ViewError> {
        validate_view(v)?;
        let json = serde_json::to_string(v).map_err(|e| ViewError::Io(e.to_string()))?;
        let target = self.path_for(&v.id);
        let tmp = self.dir.join(format!(
            ".{}.{}.{}.tmp",
            v.id,
            std::process::id(),
            NEXT_TMP.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let result = std::fs::write(&tmp, &json).and_then(|_| std::fs::rename(&tmp, &target));
        if let Err(e) = result {
            let _ = std::fs::remove_file(&tmp);
            return Err(ViewError::Io(e.to_string()));
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Option<GraphView>, ViewError> {
        if !is_valid_view_id(id) {
            return Err(ViewError::InvalidId(id.to_string()));
        }
        let path = self.path_for(id);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(ViewError::Io(e.to_string())),
        };
        if !meta.file_type().is_file() {
            return Err(ViewError::Corrupt(id.to_string()));
        }
        if meta.len() > MAX_VIEW_BYTES as u64 {
            return Err(ViewError::Corrupt(id.to_string()));
        }
        let bytes = std::fs::read(&path).map_err(|e| ViewError::Io(e.to_string()))?;
        let v: GraphView =
            serde_json::from_slice(&bytes).map_err(|_| ViewError::Corrupt(id.to_string()))?;
        if v.id != id {
            return Err(ViewError::Corrupt(id.to_string()));
        }
        validate_view(&v)?;
        Ok(Some(v))
    }

    pub fn list(&self) -> Result<Vec<GraphView>, ViewError> {
        let entries = std::fs::read_dir(&self.dir).map_err(|e| ViewError::Io(e.to_string()))?;
        let mut views = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| ViewError::Io(e.to_string()))?;
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".json") || name.starts_with('.') {
                continue;
            }
            let id = name.trim_end_matches(".json");
            if !is_valid_view_id(id) {
                continue;
            }
            let path = entry.path();
            let meta = path
                .symlink_metadata()
                .map_err(|e| ViewError::Io(e.to_string()))?;
            if !meta.file_type().is_file() {
                return Err(ViewError::Corrupt(id.to_string()));
            }
            if meta.len() > MAX_VIEW_BYTES as u64 {
                return Err(ViewError::Corrupt(id.to_string()));
            }
            let bytes = std::fs::read(&path).map_err(|e| ViewError::Io(e.to_string()))?;
            let v: GraphView =
                serde_json::from_slice(&bytes).map_err(|_| ViewError::Corrupt(id.to_string()))?;
            if v.id != id {
                return Err(ViewError::Corrupt(id.to_string()));
            }
            validate_view(&v)?;
            views.push(v);
        }
        views.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(views)
    }

    pub fn delete(&self, id: &str) -> Result<bool, ViewError> {
        if !is_valid_view_id(id) {
            return Err(ViewError::InvalidId(id.to_string()));
        }
        let path = self.path_for(id);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(ViewError::Io(e.to_string())),
        }
    }
}

static NEXT_TMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::*;

    struct TmpDir(std::path::PathBuf);
    impl TmpDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let p = std::env::temp_dir()
                .join(format!("kr0ki-views-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            TmpDir(p)
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn view(id: &str) -> GraphView {
        GraphView {
            id: id.into(),
            name: format!("view {id}"),
            query: "SELECT ?s WHERE { ?s ?p ?o }".into(),
            graphs: vec!["urn:kr0ki:graph:t".into()],
        }
    }

    #[test]
    fn put_get_list_delete_round_trip() {
        let d = TmpDir::new("rt");
        let s = ViewStore::open(&d.0).unwrap();
        s.put(&view("b")).unwrap();
        s.put(&view("a")).unwrap();
        assert_eq!(s.get("a").unwrap(), Some(view("a")));
        assert_eq!(s.get("zzz").unwrap(), None);
        let ids: Vec<String> = s.list().unwrap().into_iter().map(|v| v.id).collect();
        assert_eq!(ids, ["a", "b"]);
        assert!(s.delete("a").unwrap());
        assert!(!s.delete("a").unwrap());
        assert_eq!(s.list().unwrap().len(), 1);
    }

    #[test]
    fn ids_are_validated_before_touching_disk() {
        let d = TmpDir::new("ids");
        let s = ViewStore::open(&d.0).unwrap();
        let long = "a".repeat(64);
        for bad in ["../x", "A", "", long.as_str(), "a/b", "a.json", "-a", "a b"] {
            assert!(
                matches!(s.put(&view(bad)), Err(ViewError::InvalidId(_))),
                "put {bad:?}"
            );
            assert!(
                matches!(s.get(bad), Err(ViewError::InvalidId(_))),
                "get {bad:?}"
            );
            assert!(
                matches!(s.delete(bad), Err(ViewError::InvalidId(_))),
                "delete {bad:?}"
            );
        }
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 0);
        assert!(is_valid_view_id(&"a".repeat(63)));
        assert!(!is_valid_view_id(&"a".repeat(64)));
    }

    #[test]
    fn queries_names_and_graphs_are_validated() {
        let d = TmpDir::new("q");
        let s = ViewStore::open(&d.0).unwrap();
        let mut v = view("v");
        v.query = "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }".into();
        assert!(matches!(s.put(&v), Err(ViewError::InvalidQuery(_))));
        v.query = "SELECT * WHERE { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } }".into();
        assert!(matches!(s.put(&v), Err(ViewError::InvalidQuery(_))));
        v.query = "ASK { ?s ?p ?o }".into();
        assert!(s.put(&v).is_ok());
        let mut w = view("w");
        w.graphs = vec!["urn:x> . DROP".into()];
        assert!(matches!(s.put(&w), Err(ViewError::InvalidGraph(_))));
        let mut w = view("w");
        w.name = "  ".into();
        assert!(matches!(s.put(&w), Err(ViewError::InvalidName(_))));
        assert_eq!(s.list().unwrap().len(), 1);
    }

    #[test]
    fn list_ignores_temp_files_and_reports_corrupt_ones() {
        let d = TmpDir::new("tmp");
        let s = ViewStore::open(&d.0).unwrap();
        s.put(&view("a")).unwrap();
        std::fs::write(d.0.join(".a.1.2.tmp"), "{partial").unwrap();
        assert_eq!(s.list().unwrap().len(), 1);
        std::fs::write(d.0.join("bad.json"), "{not json").unwrap();
        assert!(matches!(s.get("bad"), Err(ViewError::Corrupt(_))));
        assert!(matches!(s.list(), Err(ViewError::Corrupt(_))));
    }

    #[test]
    fn a_file_whose_stored_id_differs_from_its_name_is_corrupt() {
        let d = TmpDir::new("mismatch");
        let s = ViewStore::open(&d.0).unwrap();
        s.put(&view("a")).unwrap();
        std::fs::rename(d.0.join("a.json"), d.0.join("b.json")).unwrap();
        assert!(matches!(s.get("b"), Err(ViewError::Corrupt(_))));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_view_files_are_refused() {
        let d = TmpDir::new("sym");
        let o = TmpDir::new("sym-target");
        ViewStore::open(&o.0).unwrap().put(&view("b")).unwrap();
        let s = ViewStore::open(&d.0).unwrap();
        std::os::unix::fs::symlink(o.0.join("b.json"), d.0.join("b.json")).unwrap();
        assert!(matches!(s.get("b"), Err(ViewError::Corrupt(_))));
        assert!(matches!(s.list(), Err(ViewError::Corrupt(_))));
    }

    #[test]
    fn list_only_considers_files_named_after_valid_ids() {
        let d = TmpDir::new("names");
        let s = ViewStore::open(&d.0).unwrap();
        s.put(&view("a")).unwrap();
        std::fs::write(d.0.join("Upper.json"), "garbage").unwrap();
        std::fs::write(d.0.join("notes.txt"), "garbage").unwrap();
        std::fs::write(d.0.join("has space.json"), "garbage").unwrap();
        assert_eq!(s.list().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_put_leaves_no_temp_file() {
        let d = TmpDir::new("fail");
        let s = ViewStore::open(&d.0).unwrap();
        std::fs::create_dir(d.0.join("x.json")).unwrap();
        assert!(matches!(s.put(&view("x")), Err(ViewError::Io(_))));
        let leftovers = std::fs::read_dir(&d.0)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .map(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn concurrent_puts_never_leave_a_partial_file() {
        let d = TmpDir::new("conc");
        let s = std::sync::Arc::new(ViewStore::open(&d.0).unwrap());
        let mut hs = Vec::new();
        for t in 0..2 {
            let s = s.clone();
            hs.push(std::thread::spawn(move || {
                for i in 0..50 {
                    let mut v = view("same");
                    v.name = format!("writer {t} round {i}");
                    s.put(&v).unwrap();
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let got = s.get("same").unwrap().unwrap();
        assert!(got.name.starts_with("writer "));
        assert_eq!(s.list().unwrap().len(), 1);
        let leftovers = std::fs::read_dir(&d.0)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .map(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(leftovers, 0);
    }
}

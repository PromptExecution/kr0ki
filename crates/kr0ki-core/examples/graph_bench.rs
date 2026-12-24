use std::time::Instant;

use kr0ki_core::graph::{Ask, Format, GraphBackend, Iri, MemBackend, OxigraphHttp, Select};

const TRIPLES: usize = 10_000;
const SELECT_N: usize = 200;
const ASK_N: usize = 200;
const LOAD_N: usize = 10;

fn percentile_ms(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let n = sorted.len();
    let rank = ((p / 100.0) * n as f64).ceil() as usize;
    let idx = if rank == 0 { 0 } else { (rank - 1).min(n - 1) };
    sorted[idx]
}

fn bench_doc() -> Vec<u8> {
    let mut doc = Vec::new();
    for i in 0..TRIPLES {
        doc.extend_from_slice(format!("<urn:bench:s{i}> <urn:bench:p> \"v{i}\" .\n").as_bytes());
    }
    doc
}

enum Backend {
    Mem(MemBackend),
    Http(OxigraphHttp),
}

impl Backend {
    async fn load(
        &self,
        graph: &Iri,
        format: Format,
        body: &[u8],
    ) -> Result<usize, kr0ki_core::graph::GraphError> {
        match self {
            Backend::Mem(b) => b.load(graph, format, body).await,
            Backend::Http(b) => b.load(graph, format, body).await,
        }
    }

    async fn ask(&self, q: &Ask) -> Result<bool, kr0ki_core::graph::GraphError> {
        match self {
            Backend::Mem(b) => b.ask(q).await,
            Backend::Http(b) => b.ask(q).await,
        }
    }

    async fn select(
        &self,
        q: &Select,
    ) -> Result<kr0ki_core::graph::Rows, kr0ki_core::graph::GraphError> {
        match self {
            Backend::Mem(b) => b.select(q).await,
            Backend::Http(b) => b.select(q).await,
        }
    }

    async fn drop_graph(&self, graph: &Iri) {
        if let Backend::Http(b) = self {
            b.drop_graph(graph).await.unwrap();
        }
    }
}

#[tokio::main]
async fn main() {
    if cfg!(debug_assertions) {
        println!("graph_bench: debug build, numbers are NOT representative");
    }

    let bench_graph = Iri::new("urn:kr0ki:graph:bench").unwrap();
    let doc = bench_doc();

    let mut backends: Vec<(&str, Backend)> = vec![("mem", Backend::Mem(MemBackend::new()))];
    let http_url = std::env::var("KR0KI_TEST_OXIGRAPH");
    match http_url {
        Ok(url) => {
            let b = OxigraphHttp::new(&url, std::time::Duration::from_secs(30)).unwrap();
            backends.push(("http", Backend::Http(b)));
        }
        Err(_) => {
            println!("skipping http: KR0KI_TEST_OXIGRAPH not set");
        }
    }

    println!("| backend | workload | n | p50 ms | p95 ms | max ms |");
    println!("|---------|----------|---|--------|--------|--------|");

    for (name, b) in backends {
        b.load(&bench_graph, Format::Turtle, &doc).await.unwrap();

        let ask_q =
            Ask::parse("ASK { GRAPH <urn:kr0ki:graph:bench> { <urn:bench:s0> ?p ?o } }").unwrap();
        let mut ask_times = Vec::with_capacity(ASK_N);
        b.ask(&ask_q).await.unwrap();
        for _ in 0..ASK_N {
            let start = Instant::now();
            b.ask(&ask_q).await.unwrap();
            ask_times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        ask_times.sort_by(f64::total_cmp);
        println!(
            "| {name} | ask | {ASK_N} | {:.3} | {:.3} | {:.3} |",
            percentile_ms(&ask_times, 50.0),
            percentile_ms(&ask_times, 95.0),
            ask_times.last().unwrap_or(&0.0)
        );

        let select_q = Select::parse("SELECT ?s ?o WHERE { GRAPH <urn:kr0ki:graph:bench> { ?s <urn:bench:p> ?o } } LIMIT 100").unwrap();
        let mut select_times = Vec::with_capacity(SELECT_N);
        b.select(&select_q).await.unwrap();
        for _ in 0..SELECT_N {
            let start = Instant::now();
            let rows = b.select(&select_q).await.unwrap();
            select_times.push(start.elapsed().as_secs_f64() * 1000.0);
            if rows.rows.len() != 100 {
                panic!("select100 returned {} rows, expected 100", rows.rows.len());
            }
        }
        select_times.sort_by(f64::total_cmp);
        println!(
            "| {name} | select100 | {SELECT_N} | {:.3} | {:.3} | {:.3} |",
            percentile_ms(&select_times, 50.0),
            percentile_ms(&select_times, 95.0),
            select_times.last().unwrap_or(&0.0)
        );

        let mut load_times = Vec::with_capacity(LOAD_N);
        for k in 0..LOAD_N {
            let load_graph = Iri::new(&format!("urn:kr0ki:graph:bench-load-{k}")).unwrap();
            let start = Instant::now();
            b.load(&load_graph, Format::Turtle, &doc).await.unwrap();
            load_times.push(start.elapsed().as_secs_f64() * 1000.0);
            b.drop_graph(&load_graph).await;
        }
        load_times.sort_by(f64::total_cmp);
        println!(
            "| {name} | load10k | {LOAD_N} | {:.3} | {:.3} | {:.3} |",
            percentile_ms(&load_times, 50.0),
            percentile_ms(&load_times, 95.0),
            load_times.last().unwrap_or(&0.0)
        );

        b.drop_graph(&bench_graph).await;
    }
}

#[cfg(test)]
mod tests {
    use super::percentile_ms;

    #[test]
    fn nearest_rank_percentiles() {
        let v: Vec<f64> = (1..=10).map(|x| x as f64).collect();
        assert_eq!(percentile_ms(&v, 50.0), 5.0);
        assert_eq!(percentile_ms(&v, 95.0), 10.0);
        assert_eq!(percentile_ms(&v, 100.0), 10.0);
        assert_eq!(percentile_ms(&v, 0.0), 1.0);
    }

    #[test]
    fn empty_input_is_zero_not_a_panic() {
        assert_eq!(percentile_ms(&[], 95.0), 0.0);
    }
}

//! Work counts and retained heap at the library's operation boundaries. Run alone:
//! the counters observe the test process, including its Tokio and SQLite threads.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use tokio_util::sync::CancellationToken;

use crate::{
    config,
    human::{self, Submission},
    monitor::live,
    project::{self, VerifyOptions, selection::Selection, verify::reserve},
    review::ArtifactDeclarations,
    runs::Origin,
    runtime::Verdict,
    store::{self, Receipts},
    types::{ArtifactName, RunId, Timestamp},
};

static COUNTING: AtomicBool = AtomicBool::new(false);
static DECLARATIONS: AtomicU64 = AtomicU64::new(0);
static WORKSPACES: AtomicU64 = AtomicU64::new(0);
static CONTENT: AtomicU64 = AtomicU64::new(0);
static ALLOCATED: AtomicU64 = AtomicU64::new(0);
// A block can predate the measurement and be freed during it. Track the live total
// continuously so both sides of its lifetime are counted even across sample boundaries.
static LIVE: AtomicU64 = AtomicU64::new(0);

fn count(counter: &AtomicU64, amount: u64) {
    if COUNTING.load(Relaxed) {
        counter.fetch_add(amount, Relaxed);
    }
}

pub(crate) fn declaration_read() {
    count(&DECLARATIONS, 1);
}

pub(crate) fn workspace_read() {
    count(&WORKSPACES, 1);
}

pub(crate) fn content_read() {
    count(&CONTENT, 1);
}

struct Allocations;

#[global_allocator]
static ALLOCATOR: Allocations = Allocations;

// SAFETY: Allocation and deallocation use the same allocator and unmodified layouts. The
// counter never allocates. The default realloc/alloc_zeroed implementations use these methods.
unsafe impl GlobalAlloc for Allocations {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: GlobalAlloc's caller supplies a valid nonzero layout.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let size = layout.size() as u64;
            count(&ALLOCATED, size);
            LIVE.fetch_add(size, Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as u64, Relaxed);
        // SAFETY: Every pointer came from System with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

struct Count;

impl Count {
    fn start() -> Self {
        assert!(!COUNTING.load(Relaxed));
        for counter in [&DECLARATIONS, &WORKSPACES, &CONTENT, &ALLOCATED] {
            counter.store(0, Relaxed);
        }
        COUNTING.store(true, Relaxed);
        Self
    }

    fn finish(self) -> Sample {
        drop(self);
        Sample(BTreeMap::from([
            ("declaration-reads", DECLARATIONS.load(Relaxed) as f64),
            ("workspace-reads", WORKSPACES.load(Relaxed) as f64),
            ("declared-workspace-reads", WORKSPACES.load(Relaxed) as f64),
            ("content-reads", CONTENT.load(Relaxed) as f64),
            ("allocated-bytes", ALLOCATED.load(Relaxed) as f64),
        ]))
    }
}

impl Drop for Count {
    fn drop(&mut self) {
        COUNTING.store(false, Relaxed);
    }
}

struct Sample(BTreeMap<&'static str, f64>);

impl Sample {
    fn retained(before: u64) -> Self {
        let bytes = LIVE.load(Relaxed).saturating_sub(before);
        Self(BTreeMap::from([("retained-bytes", bytes as f64)]))
    }
}

type Series = BTreeMap<(&'static str, &'static str), Vec<(usize, Sample)>>;

fn record(series: &mut Series, op: &'static str, axis: &'static str, size: usize, sample: Sample) {
    series.entry((op, axis)).or_default().push((size, sample));
}

struct Fixture {
    _root: tempfile::TempDir,
    repo: PathBuf,
    state: PathBuf,
    files: usize,
}

impl Fixture {
    fn new(workspace: usize, scope: usize, files: usize) -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let definitions = repo.join(".artifactize");
        let inputs = repo.join("inputs");
        fs::create_dir_all(&definitions).unwrap();
        fs::create_dir(&inputs).unwrap();
        for n in 0..files {
            fs::write(
                inputs.join(format!("file-{n}.txt")),
                format!("content {n}\n"),
            )
            .unwrap();
        }
        fs::write(
            definitions.join("tools.artf"),
            r#"tool inspect = { human read = builtin(op = "read", args = ["file-0.txt"]) }"#,
        )
        .unwrap();
        fs::write(
            definitions.join("macros.artf"),
            r#"
            artf! reviewed() : inspect = {
              path = "inputs/"
              eval approve : human = {
                title = "Approve the fixture"
                instruction = "Approve @{artf self}."
              }
            }
            "#,
        )
        .unwrap();
        fs::write(
            definitions.join("selected.artf"),
            "artf selected = reviewed!()",
        )
        .unwrap();
        // Selected eval scopes overlap on the same folder. Only S describes which related
        // declarations planning needs. The other entries vary workspace size independently.
        for n in 1..workspace {
            let text = if n <= scope {
                format!(
                    "artf member-{n} : files = {{ path = \"inputs/\" eval review : human = {{ title = \"Review the fixture\" instruction = \"Review @{{artf selected}}.\" }} }}"
                )
            } else {
                format!("artf member-{n} = {{ path = \"inputs/\" basis = true }}")
            };
            fs::write(definitions.join(format!("member-{n}.artf")), text).unwrap();
        }
        let state = root.path().join("state");
        Self {
            _root: root,
            repo,
            state,
            files,
        }
    }

    fn selection(scope: usize) -> Selection {
        Selection::Artifacts {
            artifact_ids: std::iter::once("selected".parse().unwrap())
                .chain((1..=scope).map(|n| format!("member-{n}").parse().unwrap()))
                .collect(),
        }
    }

    async fn reserve(&self, selection: &Selection) -> crate::types::RunId {
        self.reserve_with(selection, &VerifyOptions::default())
            .await
    }

    async fn reserve_with(
        &self,
        selection: &Selection,
        options: &VerifyOptions,
    ) -> crate::types::RunId {
        reserve(
            &self.repo,
            Some(&self.state),
            selection,
            options,
            None,
            None,
            &Origin::Cli,
        )
        .await
        .unwrap()
        .0
    }

    async fn status(&self, selection: &Selection) -> project::StatusView {
        project::status(
            &self.repo,
            Some(&self.state),
            selection,
            &VerifyOptions {
                force: true,
                ..VerifyOptions::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap()
    }

    async fn forecast(
        &self,
        selection: &Selection,
        sites: Arc<config::SiteIndex>,
    ) -> live::Current {
        live::scan_scope(
            &self.repo,
            &self.state,
            selection,
            Some(sites),
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap()
    }

    async fn finished_runs(&self, selection: &Selection, count: usize) -> Vec<RunId> {
        let receipts = Receipts::open(&self.state, &self.repo).await.unwrap();
        let mut ids = Vec::with_capacity(count);
        let mut last = time::OffsetDateTime::UNIX_EPOCH;
        for _ in 0..count {
            let id = self.reserve(selection).await;
            let view = store::read_run(&self.state, id.as_str()).await.unwrap();
            let mut run = view.run;
            let [request] = view.requests.as_slice() else {
                panic!("one request per finished Run");
            };
            let mut request = request.as_ref().clone();
            // Each Run must actually update Current, not hit its stale-evidence guard.
            last = last.max(run.created_at.time()) + time::Duration::NANOSECOND;
            let at = Timestamp::new(last).unwrap();
            run.state = store::RunState::Green { at };
            request.state = store::RequestState::completed(
                store::ExecutionResult::Human {
                    verdict: Verdict::Green,
                    issues: vec![],
                },
                at,
            );
            receipts.finish(&run, &[request]).await.unwrap();
            ids.push(id);
        }
        receipts.close().await.unwrap();
        ids
    }

    fn stored_bytes(&self, run: &crate::types::RunId) -> i64 {
        let db = rusqlite::Connection::open_with_flags(
            self.state.join(store::DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row(
            "SELECT length(r.data) + length(d.data) + (SELECT sum(length(q.data)) FROM requests q WHERE q.run_id = r.id) FROM runs r JOIN run_definitions d ON d.run_id=r.id WHERE r.id=?",
            [run],
            |row| row.get(0),
        ).unwrap()
    }

    async fn human(&self, series: &mut Series, workspace: usize) -> crate::types::RunId {
        let run = self.reserve(&Self::selection(0)).await;
        let view = store::read_run(&self.state, run.as_str()).await.unwrap();
        let id = view.requests[0].id.clone();
        let receipts = Receipts::open(&self.state, &self.repo).await.unwrap();
        let cancellation = CancellationToken::new();
        // Keep the owned executor alive through the sign-off and join it before removing files.
        let (worker, actions) = tokio::join!(
            project::verify::execute(view.run, &receipts, cancellation.clone()),
            async {
                let result = tokio::time::timeout(Duration::from_secs(60), async {
                    loop {
                        if let Ok(request) = receipts.waiting_human(&id).await {
                            break request;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await;
                let Ok(request) = result else {
                    cancellation.cancel();
                    return Err("Fixture Human request did not become answerable".to_owned());
                };
                let reviewer = "perf-fixture".parse().unwrap();
                let tool = "inspect_read_selected".parse().unwrap();
                let answer = Submission::new(Verdict::Green, vec![]).unwrap();

                let counter = Count::start();
                human::preview_tool_commands(Arc::new(request)).await?;
                record(series, "human-open", "W", workspace, counter.finish());

                let counter = Count::start();
                human::claim(&receipts, &id, &reviewer).await?;
                record(series, "human-claim", "W", workspace, counter.finish());

                let counter = Count::start();
                call_tool(&receipts, &id, &reviewer, &tool).await?;
                record(series, "human-tool", "W", workspace, counter.finish());

                let counter = Count::start();
                human::submit(&receipts, &id, &reviewer, &answer, CancellationToken::new()).await?;
                record(series, "human-submit", "W", workspace, counter.finish());
                Ok(())
            },
        );
        worker.unwrap();
        actions.unwrap();
        receipts.close().await.unwrap();
        run
    }
}

async fn call_tool(
    receipts: &Receipts,
    id: &crate::types::RequestId,
    reviewer: &crate::types::ReviewerId,
    tool: &config::ToolName,
) -> Result<(), String> {
    let result = human::run_human_tool(
        receipts,
        id,
        reviewer,
        tool,
        CancellationToken::new(),
        crate::review::log::Run::unwatched(),
    )
    .await?;
    assert!(!result.is_error(), "{:?}", result.content());
    Ok(())
}

async fn config_and_scope(series: &mut Series) {
    for workspace in [1_000, 2_000, 4_000, 8_000] {
        let fixture = Fixture::new(workspace, 1, 4);
        let count = Count::start();
        let snapshot = config::read_workspace_config(&fixture.repo).unwrap();
        let sample = count.finish();
        assert_eq!(snapshot.artifacts.len(), workspace);
        drop(snapshot);
        record(series, "config-check", "W", workspace, sample);

        let count = Count::start();
        let mut graph = crate::monitor::live::outline(&fixture.repo).unwrap();
        record(series, "graph-open", "W", workspace, count.finish());
        let selected = "selected".parse().unwrap();
        let count = Count::start();
        ArtifactDeclarations::read_indexed(&fixture.repo, &selected, &graph.sites)
            .unwrap()
            .tools()
            .unwrap();
        record(series, "detail-tools", "W", workspace, count.finish());

        let count = Count::start();
        let expansion = config::expand::indexed(&fixture.repo, &graph.sites, &selected).unwrap();
        assert_eq!(expansion.macro_name.as_deref(), Some("reviewed!"));
        record(series, "detail-source", "W", workspace, count.finish());

        let selection = Fixture::selection(1);
        let count = Count::start();
        fixture.status(&selection).await;
        record(series, "cold-status", "W", workspace, count.finish());
        scoped(series, &fixture, graph.sites.clone(), "W", workspace, 1).await;
        let run = fixture.human(series, workspace).await;
        let count = Count::start();
        let place = crate::monitor::live::Place::Folder(
            crate::platform::canonicalize(&fixture.repo).unwrap(),
        );
        apply_finished_run(&fixture, &place, &mut graph, &run).await;
        let mut sample = count.finish();
        sample
            .0
            .insert("workspace-scans", sample.0["workspace-reads"]);
        record(series, "graph-run-finished", "W", workspace, sample);
    }
    for scope in [1, 2, 4, 8] {
        let fixture = Fixture::new(1_000, 8, 4);
        let sites = Arc::new(config::SiteIndex::read(&fixture.repo).unwrap());
        scoped(series, &fixture, sites, "S", scope, scope).await;
    }
}

async fn scoped(
    series: &mut Series,
    fixture: &Fixture,
    sites: Arc<config::SiteIndex>,
    axis: &'static str,
    size: usize,
    scope: usize,
) {
    let selection = Fixture::selection(scope);
    let count = Count::start();
    fixture.forecast(&selection, sites).await;
    record(series, "scoped-status", axis, size, count.finish());
    let count = Count::start();
    let run = fixture
        .reserve_with(
            &selection,
            &VerifyOptions {
                reuse_only: [config::ProfileKind::Human].into(),
                ..VerifyOptions::default()
            },
        )
        .await;
    record(series, "cold-admission", axis, size, count.finish());
    let view = store::read_run(&fixture.state, run.as_str()).await.unwrap();
    let receipts = Receipts::open(&fixture.state, &fixture.repo).await.unwrap();
    let count = Count::start();
    project::verify::execute(view.run, &receipts, CancellationToken::new())
        .await
        .unwrap();
    record(series, "scoped-plan", axis, size, count.finish());
    receipts.close().await.unwrap();
}

async fn content_and_history(series: &mut Series) {
    for files in [32, 64, 128, 256] {
        let fixture = Fixture::new(8, 4, files);
        let selection = Fixture::selection(2);
        let sites = Arc::new(config::SiteIndex::read(&fixture.repo).unwrap());
        let count = Count::start();
        fixture.forecast(&selection, sites).await;
        record(series, "scoped-status", "F", files, count.finish());

        let count = Count::start();
        fixture.status(&Selection::All).await;
        let mut sample = count.finish();
        sample.0.insert(
            "reads-per-file",
            sample.0["content-reads"] / fixture.files as f64,
        );
        record(series, "full-status", "F", files, sample);
    }

    let fixture = Fixture::new(8, 4, 4);
    let selection = Fixture::selection(1);
    for previous in 0..=16 {
        let id = fixture.reserve(&selection).await;
        if [2, 4, 8, 16].contains(&previous) {
            let bytes = fixture.stored_bytes(&id) as f64;
            record(
                series,
                "scoped-plan",
                "R",
                previous,
                Sample(BTreeMap::from([("stored-bytes", bytes)])),
            );
        }
    }
}

fn open_detail(fixture: &Fixture, graph: &live::Current, selected: &ArtifactName) {
    // The desktop's definition command reads the shown node; Tools and Source read its sites.
    let node = graph.artifact(selected).unwrap();
    assert!(node.definition.ends_with("selected.artf"));
    let tools = ArtifactDeclarations::read_indexed(&fixture.repo, selected, &graph.sites)
        .unwrap()
        .tools()
        .unwrap();
    assert!(!tools.is_empty());
    let source = config::expand::indexed(&fixture.repo, &graph.sites, selected).unwrap();
    assert_eq!(source.macro_name.as_deref(), Some("reviewed!"));
}

async fn apply_finished_run(
    fixture: &Fixture,
    place: &live::Place,
    graph: &mut live::Current,
    run: &RunId,
) {
    let evidence = live::current_run(&fixture.state, place, run).await.unwrap();
    assert!(graph.apply_run(evidence));
}

async fn repeated_actions(series: &mut Series) {
    const REPEATS: [usize; 4] = [1, 2, 4, 8];
    let fixture = Fixture::new(1_000, 1, 4);
    let selected: ArtifactName = "selected".parse().unwrap();
    let selection = Selection::Artifact {
        artifact_id: selected.clone(),
    };
    // All samples share one workspace and the same history, regardless of N.
    let runs = fixture
        .finished_runs(&selection, 1 + REPEATS.into_iter().max().unwrap())
        .await;
    let (initial, runs) = runs.split_first().unwrap();
    let place = live::Place::Folder(crate::platform::canonicalize(&fixture.repo).unwrap());
    let outline = live::outline(&fixture.repo).unwrap();

    for n in REPEATS {
        let before = LIVE.load(Relaxed);
        for _ in 0..n {
            open_detail(&fixture, &outline, &selected);
        }
        record(series, "detail-open", "N", n, Sample::retained(before));

        let mut graph = outline.clone();
        // Include the current forecast and evidence in the baselines: replacing them
        // should not retain an additional copy on any repetition.
        let checked = fixture.forecast(&selection, graph.sites.clone()).await;
        graph.merge_scope(checked);
        assert_ne!(
            graph.artifact(&selected).unwrap().plan,
            live::Plan::Unchecked
        );
        let before = LIVE.load(Relaxed);
        for _ in 0..n {
            let checked = fixture.forecast(&selection, graph.sites.clone()).await;
            graph.merge_scope(checked);
        }
        record(series, "scope-check", "N", n, Sample::retained(before));
        drop(graph);

        let mut graph = outline.clone();
        apply_finished_run(&fixture, &place, &mut graph, initial).await;
        let before = LIVE.load(Relaxed);
        for run in &runs[..n] {
            apply_finished_run(&fixture, &place, &mut graph, run).await;
        }
        record(
            series,
            "graph-run-finished",
            "N",
            n,
            Sample::retained(before),
        );
    }
}

fn contract() -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../project-specs/perf-complexity.md"),
    )
    .expect("the repository performance contract")
}

fn slope(samples: &[(f64, f64)]) -> f64 {
    let n = samples.len() as f64;
    let x = samples.iter().map(|(x, _)| x).sum::<f64>() / n;
    let y = samples.iter().map(|(_, y)| y).sum::<f64>() / n;
    let covariance = samples.iter().map(|(a, b)| (a - x) * (b - y)).sum::<f64>();
    let variance = samples.iter().map(|(a, _)| (a - x).powi(2)).sum::<f64>();
    covariance / variance
}

fn check(contract: &str, series: &Series) -> Vec<String> {
    let mut failures = Vec::new();
    for line in contract
        .lines()
        .filter(|line| line.starts_with('|'))
        .skip(2)
    {
        let [op, metric, axis, kind, bound, tolerance, rule]: [&str; 7] = line
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let label = format!("{op}: {metric} vs {axis}");
        let values: Vec<_> = series
            .get(&(op, axis))
            .into_iter()
            .flatten()
            .filter_map(|(x, sample)| sample.0.get(metric).map(|y| (*x as f64, *y)))
            .collect();
        if values.is_empty() {
            failures.push(format!("{label}: no measurement"));
            continue;
        }
        let bound: f64 = bound.parse().unwrap();
        let tolerance: f64 = tolerance.parse().unwrap();
        let (value, passes) = match kind {
            "order" => {
                let points: Vec<_> = values
                    .iter()
                    .map(|(x, y)| (x.ln(), y.max(1.0).ln()))
                    .collect();
                let value = slope(&points);
                (value, value <= bound + tolerance)
            }
            "max" => {
                let value = values
                    .iter()
                    .map(|(_, y)| *y)
                    .fold(f64::NEG_INFINITY, f64::max);
                (value, value <= bound + tolerance)
            }
            "min" => {
                let value = values.iter().map(|(_, y)| *y).fold(f64::INFINITY, f64::min);
                (value, value >= bound - tolerance)
            }
            _ => panic!("{label}: unknown check {kind}"),
        };
        eprintln!(
            "{label}: {kind} {value:.3}, bound {bound:.3} ± {tolerance:.3}, samples {values:?}"
        );
        if !passes {
            failures.push(format!("{label}: {value:.3} violates {rule}"));
        }
    }
    failures
}

#[tokio::test]
#[ignore = "performance Runtime eval runs this benchmark on its own"]
async fn synthetic_performance_contract() {
    let mut series = Series::new();
    config_and_scope(&mut series).await;
    content_and_history(&mut series).await;
    repeated_actions(&mut series).await;
    let failures = check(&contract(), &series);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

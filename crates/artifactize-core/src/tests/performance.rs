//! Work counts and retained heap at the library's operation boundaries. Run alone:
//! the counters observe the test process, including its Tokio and SQLite threads.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use tokio_util::sync::CancellationToken;

use crate::{
    config, human, inspect,
    limits::Limits,
    monitor::live,
    project::{self, VerifyOptions, selection::Selection, verify::reserve},
    review::{self, Answer, ArtifactDeclarations, DraftEdit, Job, Outcome},
    runs::Origin,
    runtime::Verdict,
    store::{self, Receipts},
    types::{ArtifactName, RequestId, RequestStatus, ReviewerId, RunId, RunStatus, Timestamp},
};

const WORKSPACE_SIZES: [usize; 4] = [1_000, 2_000, 4_000, 8_000];
const ACTION_COUNTS: [usize; 4] = [1, 2, 4, 8];
// Two Runs share these requests. Even at the largest H, the other Run is not empty.
const HUMAN_RUN_SIZES: [usize; 4] = [32, 64, 128, 256];
const HUMAN_REQUESTS: usize = HUMAN_RUN_SIZES[HUMAN_RUN_SIZES.len() - 1] + 1;

static COUNTING: AtomicBool = AtomicBool::new(false);
static DECLARATIONS: AtomicU64 = AtomicU64::new(0);
static UNRELATED: AtomicU64 = AtomicU64::new(0);
static DECLARATION_SCOPE: Mutex<Option<BTreeSet<PathBuf>>> = Mutex::new(None);
static WORKSPACES: AtomicU64 = AtomicU64::new(0);
static CONTENT: AtomicU64 = AtomicU64::new(0);
static SQL_STEPS: AtomicU64 = AtomicU64::new(0);
static COUNT_CONNECTION_SQL: AtomicBool = AtomicBool::new(false);
static RUN_DEFINITIONS: AtomicU64 = AtomicU64::new(0);
static FILE_READS: Mutex<Option<BTreeMap<PathBuf, u64>>> = Mutex::new(None);
static ALLOCATED: AtomicU64 = AtomicU64::new(0);
// A block can predate the measurement and be freed during it. Track the live total
// continuously so both sides of its lifetime are counted even across sample boundaries.
static LIVE: AtomicU64 = AtomicU64::new(0);

fn count(counter: &AtomicU64, amount: u64) {
    if COUNTING.load(Relaxed) {
        counter.fetch_add(amount, Relaxed);
    }
}

pub(crate) fn declaration_read(path: &Path) {
    if COUNTING.load(Relaxed) {
        DECLARATIONS.fetch_add(1, Relaxed);
        if DECLARATION_SCOPE
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|files| !files.contains(path))
        {
            UNRELATED.fetch_add(1, Relaxed);
        }
    }
}

pub(crate) fn workspace_read() {
    count(&WORKSPACES, 1);
}

/// VM steps for a Review page or count's request statement. Action and CLI listing samples
/// use the connection-level counter instead, so that a statement never counts twice.
pub(crate) fn sql_steps(steps: i32) {
    if !COUNT_CONNECTION_SQL.load(Relaxed) {
        count(&SQL_STEPS, u64::try_from(steps).unwrap_or_default());
    }
}

pub(crate) fn count_connection_sql(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    if COUNT_CONNECTION_SQL.load(Relaxed) {
        // Request a callback for each VM instruction, including work in queries that do not
        // return extra rows, such as an aggregate or a scan for a single matching request.
        db.progress_handler(
            1,
            Some(|| {
                count(&SQL_STEPS, 1);
                false
            }),
        )?;
    }
    Ok(())
}

pub(crate) fn run_definition_read() {
    count(&RUN_DEFINITIONS, 1);
}

pub(crate) fn content_read(path: &Path) {
    if COUNTING.load(Relaxed) {
        CONTENT.fetch_add(1, Relaxed);
        if let Some(reads) = FILE_READS.lock().unwrap().as_mut() {
            *reads.entry(path.to_owned()).or_default() += 1;
        }
    }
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

struct Count {
    checks_scope: bool,
}

impl Count {
    fn start() -> Self {
        Self::with_scope(None)
    }

    fn with_sql() -> Self {
        let count = Self::start();
        COUNT_CONNECTION_SQL.store(true, Relaxed);
        count
    }

    fn with_scope(files: Option<BTreeSet<PathBuf>>) -> Self {
        assert!(!COUNTING.load(Relaxed));
        let checks_scope = files.is_some();
        *DECLARATION_SCOPE.lock().unwrap() = files;
        for counter in [
            &DECLARATIONS,
            &UNRELATED,
            &WORKSPACES,
            &CONTENT,
            &SQL_STEPS,
            &RUN_DEFINITIONS,
            &ALLOCATED,
        ] {
            counter.store(0, Relaxed);
        }
        COUNTING.store(true, Relaxed);
        Self { checks_scope }
    }

    fn finish(self) -> Sample {
        let checks_scope = self.checks_scope;
        drop(self);
        let mut measures = BTreeMap::from([
            ("declaration-reads", DECLARATIONS.load(Relaxed) as f64),
            ("workspace-reads", WORKSPACES.load(Relaxed) as f64),
            ("declared-workspace-reads", WORKSPACES.load(Relaxed) as f64),
            ("content-reads", CONTENT.load(Relaxed) as f64),
            ("sql-steps", SQL_STEPS.load(Relaxed) as f64),
            ("run-definition-reads", RUN_DEFINITIONS.load(Relaxed) as f64),
            ("allocated-bytes", ALLOCATED.load(Relaxed) as f64),
        ]);
        if checks_scope {
            measures.insert(
                "unrelated-declaration-reads",
                UNRELATED.load(Relaxed) as f64,
            );
        }
        Sample(measures)
    }
}

impl Drop for Count {
    fn drop(&mut self) {
        COUNTING.store(false, Relaxed);
        COUNT_CONNECTION_SQL.store(false, Relaxed);
        if self.checks_scope {
            *DECLARATION_SCOPE.lock().unwrap() = None;
        }
    }
}

struct FileReads;

impl FileReads {
    fn start(expected: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut reads = FILE_READS.lock().unwrap();
        assert!(reads.is_none());
        *reads = Some(expected.into_iter().map(|path| (path, 0)).collect());
        Self
    }

    fn max(self) -> u64 {
        let reads = FILE_READS.lock().unwrap().take().unwrap();
        for (path, reads) in &reads {
            assert_ne!(*reads, 0, "full-status skipped {path:?}");
        }
        reads.into_values().max().unwrap()
    }
}

impl Drop for FileReads {
    fn drop(&mut self) {
        *FILE_READS.lock().unwrap() = None;
    }
}

struct Sample(BTreeMap<&'static str, f64>);
type Series = BTreeMap<(&'static str, &'static str), Vec<(usize, Sample)>>;

fn record(series: &mut Series, op: &'static str, axis: &'static str, size: usize, sample: Sample) {
    series.entry((op, axis)).or_default().push((size, sample));
}

struct Fixture {
    _root: tempfile::TempDir,
    repo: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn input_name(n: usize) -> String {
        format!("file-{n}.txt")
    }

    fn new(workspace: usize, scope: usize, files: usize) -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let definitions = repo.join(".artifactize");
        let inputs = repo.join("inputs");
        fs::create_dir_all(&definitions).unwrap();
        fs::create_dir(&inputs).unwrap();
        for n in 0..files {
            fs::write(inputs.join(Self::input_name(n)), format!("content {n}\n")).unwrap();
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
        }
    }

    fn selection(scope: usize) -> Selection {
        Selection::Artifacts {
            artifact_ids: std::iter::once("selected".parse().unwrap())
                .chain((1..=scope).map(|n| format!("member-{n}").parse().unwrap()))
                .collect(),
        }
    }

    fn declaration_files(&self, scope: usize) -> BTreeSet<PathBuf> {
        let definitions = crate::platform::canonicalize(&self.repo)
            .unwrap()
            .join(".artifactize");
        ["selected.artf", "macros.artf", "tools.artf"]
            .into_iter()
            .map(|file| definitions.join(file))
            .chain((1..=scope).map(|n| definitions.join(format!("member-{n}.artf"))))
            .collect()
    }

    async fn reserve(&self, selection: &Selection) -> RunId {
        self.reserve_in(&self.state, selection, &VerifyOptions::default())
            .await
    }

    async fn admit_plan(&self, selection: &Selection) -> RunId {
        let options = VerifyOptions {
            reuse_only: [config::ProfileKind::Human].into(),
            ..VerifyOptions::default()
        };
        self.reserve_in(&self.state, selection, &options).await
    }

    async fn reserve_in(
        &self,
        state: &Path,
        selection: &Selection,
        options: &VerifyOptions,
    ) -> RunId {
        reserve(
            &self.repo,
            Some(state),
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
        live::scan_scope_in(
            &self.repo,
            &self.state,
            selection,
            Some(sites),
            CancellationToken::new(),
            |_| {},
            Some(&isolated_env()),
        )
        .await
        .unwrap()
    }

    async fn finished_runs(&self, state: &Path, selection: &Selection, count: usize) -> Vec<RunId> {
        let receipts = Receipts::open(state, &self.repo).await.unwrap();
        let mut ids = Vec::with_capacity(count);
        let mut last = time::OffsetDateTime::UNIX_EPOCH;
        for _ in 0..count {
            let id = self
                .reserve_in(state, selection, &VerifyOptions::default())
                .await;
            let view = store::read_run(state, id.as_str()).await.unwrap();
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

    async fn deferred_review(&self, run: &RunId, size: usize) -> RequestId {
        Limits::set_signoff_idle_grace(&self.state, Duration::ZERO).unwrap();
        let admitted = store::read_run(&self.state, run.as_str()).await.unwrap();
        assert_eq!(admitted.requests.len(), size);
        assert_eq!(
            admitted
                .run
                .definitions
                .graph()
                .unwrap()
                .artifacts()
                .count(),
            size
        );
        let receipts = Receipts::open(&self.state, &self.repo).await.unwrap();
        // The counters cover the full process. Join the Run and close its receipts before
        // measuring, so the scheduler and its reads never count as a person's action.
        project::verify::execute_in(
            admitted.run,
            &receipts,
            CancellationToken::new(),
            Some(isolated_env()),
            None,
        )
        .await
        .unwrap();
        receipts.close().await.unwrap();
        let finished = store::read_run(&self.state, run.as_str()).await.unwrap();
        assert_eq!(finished.run.status(), RunStatus::Yellow);
        let request = finished
            .requests
            .iter()
            .find(|request| request.eval_id.as_str() == "selected/approve")
            .unwrap();
        assert_eq!(request.status(), RequestStatus::Deferred);
        request.id.clone()
    }
}

async fn human_actions(
    series: &mut Series,
    fixture: &Fixture,
    id: &RequestId,
    axis: &'static str,
    size: usize,
) {
    let state = &fixture.state;
    let reviewer = "perf-fixture".parse::<ReviewerId>().unwrap();
    let (log, mut events) = review::log::channel();
    let env = isolated_env();
    let run_job = |job: Job| {
        job.run_in(
            state.clone(),
            reviewer.clone(),
            CancellationToken::new(),
            log.clone(),
            Some(&env),
        )
    };

    if axis == "W" {
        let request = review::request(state, id).await.unwrap();
        let count = Count::start();
        human::preview_tool_commands(request.request).await.unwrap();
        record(series, "human-open", axis, size, count.finish());
    }

    let count = Count::with_sql();
    let outcome = run_job(Job::Claim { id: id.clone() }).await;
    record(series, "human-claim", axis, size, count.finish());
    assert!(
        matches!(&outcome, Outcome::Claimed { result: Ok((claim, true)) }
        if claim.request_id == *id && claim.reviewer == reviewer),
        "{outcome:?}"
    );

    for (action, verdict) in [
        ("human-choose-red", Verdict::Red),
        ("human-choose-green", Verdict::Green),
    ] {
        let count = Count::with_sql();
        let draft = review::edit_draft(state, id, &reviewer, DraftEdit::Verdict { verdict })
            .await
            .unwrap();
        record(series, action, axis, size, count.finish());
        assert_eq!(draft.verdict, Some(verdict));
    }

    let tool = "inspect_read_selected".parse().unwrap();
    let count = Count::with_sql();
    let outcome = run_job(Job::Run {
        id: id.clone(),
        tool,
        claim: false,
    })
    .await;
    record(series, "human-tool", axis, size, count.finish());
    assert!(
        matches!(&outcome, Outcome::Ran { result: Ok(result), .. }
        if !result.is_error()),
        "{outcome:?}"
    );
    let start = events.try_recv().unwrap();
    assert!(
        matches!(start.kind, review::log::Kind::Start { operation, artifact, .. }
        if operation == "inspect.read" && artifact == "selected")
    );

    let count = Count::with_sql();
    let outcome = run_job(Job::Release {
        ids: vec![id.clone()],
        quit: false,
    })
    .await;
    record(series, "human-release", axis, size, count.finish());
    assert!(
        matches!(&outcome, Outcome::Released { failed, .. } if failed.is_empty()),
        "{outcome:?}"
    );
    assert!(review::request(state, id).await.unwrap().claim.is_none());
    let outcome = run_job(Job::Claim { id: id.clone() }).await;
    assert!(
        matches!(
            &outcome,
            Outcome::Claimed {
                result: Ok((_, true))
            }
        ),
        "{outcome:?}"
    );

    let count = Count::with_sql();
    let draft = review::read_draft(state, id, &reviewer)
        .await
        .unwrap()
        .unwrap();
    let outcome = run_job(Job::Submit {
        id: id.clone(),
        answer: Answer::PreparedDraft(draft),
        claim: false,
    })
    .await;
    record(series, "human-submit", axis, size, count.finish());
    assert!(
        matches!(&outcome, Outcome::Submitted { result: Ok(request), .. }
        if request.id == *id && request.status() == RequestStatus::Green),
        "{outcome:?}"
    );
}

async fn human_run_sizes(series: &mut Series) {
    for size in HUMAN_RUN_SIZES {
        let fixture = Fixture::new(HUMAN_REQUESTS, HUMAN_REQUESTS - 1, 1);
        let run = fixture.reserve(&Fixture::selection(size - 1)).await;
        // Keep the workspace, history size and total request count fixed. The extra Run's
        // requests need only be saved, not executed, and do not share the target's eval.
        let other = fixture
            .reserve(&Selection::Artifacts {
                artifact_ids: (size..HUMAN_REQUESTS)
                    .map(|n| format!("member-{n}").parse().unwrap())
                    .collect(),
            })
            .await;
        let other = store::read_run(&fixture.state, other.as_str())
            .await
            .unwrap();
        assert_eq!(other.requests.len() + size, HUMAN_REQUESTS);
        drop(other);
        let request = fixture.deferred_review(&run, size).await;
        human_actions(series, &fixture, &request, "H", size).await;
    }
}

async fn human_total_requests_guard(contract: &str) {
    let mut series = Series::new();
    for total in HUMAN_RUN_SIZES {
        let fixture = Fixture::new(total + 1, total, 1);
        let run = fixture.reserve(&Fixture::selection(0)).await;
        // Hold H = 1 fixed while growing total saved requests in a separate Run so a scan
        // across all requests cannot hide inside constant-total H samples.
        let other = fixture
            .reserve(&Selection::Artifacts {
                artifact_ids: (1..=total)
                    .map(|n| format!("member-{n}").parse().unwrap())
                    .collect(),
            })
            .await;
        let other = store::read_run(&fixture.state, other.as_str())
            .await
            .unwrap();
        assert_eq!(other.requests.len() + 1, total + 1);
        drop(other);
        let request = fixture.deferred_review(&run, 1).await;
        human_actions(&mut series, &fixture, &request, "Q", total).await;
    }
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
        if axis != "H" || kind != "order" {
            continue;
        }
        let points: Vec<_> = series
            .get(&(op, "Q"))
            .into_iter()
            .flatten()
            .filter_map(|(x, sample)| {
                sample
                    .0
                    .get(metric)
                    .map(|y| ((*x as f64).ln(), y.max(1.0).ln()))
            })
            .collect();
        assert_eq!(points.len(), HUMAN_RUN_SIZES.len(), "{op}: {metric}");
        let bound: f64 = bound.parse().unwrap();
        let tolerance: f64 = tolerance.parse().unwrap();
        let value = slope(&points);
        eprintln!(
            "{op}: {metric} vs Q (total requests): order {value:.3}, bound {bound:.3} ± {tolerance:.3}, samples {points:?}"
        );
        if value > bound + tolerance {
            failures.push(format!(
                "{op}: {metric} vs total requests {value:.3} violates {rule}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

async fn cold_requests(series: &mut Series) {
    let selection = Fixture::selection(1);
    for workspace in WORKSPACE_SIZES {
        // Give each cold request a previously unread workspace and an empty state.
        let status = Fixture::new(workspace, 1, 4);
        let count = Count::start();
        status.status(&selection).await;
        record(series, "cold-status", "W", workspace, count.finish());

        let admission = Fixture::new(workspace, 1, 4);
        let count = Count::start();
        admission.reserve(&selection).await;
        record(series, "cold-admission", "W", workspace, count.finish());
    }
}

async fn config_and_scope(series: &mut Series) {
    for workspace in WORKSPACE_SIZES {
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
        let count = Count::with_scope(Some(fixture.declaration_files(0)));
        ArtifactDeclarations::read_indexed(&fixture.repo, &selected, &graph.sites)
            .unwrap()
            .tools()
            .unwrap();
        record(series, "detail-tools", "W", workspace, count.finish());

        let count = Count::with_scope(Some(fixture.declaration_files(0)));
        let expansion = config::expand::indexed(&fixture.repo, &graph.sites, &selected).unwrap();
        assert_eq!(expansion.macro_name.as_deref(), Some("reviewed!"));
        record(series, "detail-source", "W", workspace, count.finish());

        scoped(series, &fixture, graph.sites.clone(), "W", workspace, 1).await;
        let run = fixture.reserve(&Fixture::selection(0)).await;
        let request = fixture.deferred_review(&run, 1).await;
        human_actions(series, &fixture, &request, "W", workspace).await;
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
    // S counts every declaration in scope: the requested members, `selected` and the macro
    // and tool declarations it uses.
    const SCOPES: [usize; 4] = [8, 16, 32, 64];
    for scope in SCOPES {
        let fixture = Fixture::new(1_000, SCOPES[SCOPES.len() - 1], 4);
        let sites = Arc::new(config::SiteIndex::read(&fixture.repo).unwrap());
        let size = fixture.declaration_files(scope).len();
        scoped(series, &fixture, sites, "S", size, scope).await;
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
    let count = Count::with_scope(Some(fixture.declaration_files(scope)));
    fixture.forecast(&selection, sites).await;
    record(series, "scoped-status", axis, size, count.finish());
    let run = fixture.admit_plan(&selection).await;
    let view = store::read_run(&fixture.state, run.as_str()).await.unwrap();
    let receipts = Receipts::open(&fixture.state, &fixture.repo).await.unwrap();
    let count = Count::with_scope(Some(fixture.declaration_files(scope)));
    project::verify::execute_in(
        view.run,
        &receipts,
        CancellationToken::new(),
        Some(isolated_env()),
        None,
    )
    .await
    .unwrap();
    record(series, "scoped-plan", axis, size, count.finish());
    receipts.close().await.unwrap();
}

async fn content(series: &mut Series) {
    for files in [32, 64, 128, 256] {
        let fixture = Fixture::new(8, 4, files);
        let selection = Fixture::selection(2);
        let sites = Arc::new(config::SiteIndex::read(&fixture.repo).unwrap());
        let count = Count::start();
        fixture.forecast(&selection, sites).await;
        record(series, "scoped-status", "F", files, count.finish());

        let inputs = crate::platform::canonicalize(&fixture.repo)
            .unwrap()
            .join("inputs");
        let file_reads = FileReads::start((0..files).map(|n| inputs.join(Fixture::input_name(n))));
        let count = Count::start();
        fixture.status(&Selection::All).await;
        let mut sample = count.finish();
        sample.0.insert("reads-per-file", file_reads.max() as f64);
        record(series, "full-status", "F", files, sample);
    }
}

async fn seed_run(receipts: &Receipts, state: &Path, view: &store::RunView) -> store::Run {
    let mut run = view.run.clone();
    run.state_dir = state.to_owned();
    let requests: Vec<_> = view
        .requests
        .iter()
        .map(|row| row.as_ref().clone())
        .collect();
    receipts.create_run(&run, &requests).await.unwrap();
    run
}

fn stored_bytes(state: &Path, run: &RunId) -> i64 {
    let db = rusqlite::Connection::open_with_flags(
        state.join(store::DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    // The Run's rows, and the shared definition records its definitions use: its body and
    // every record the body names.
    db.query_row(
        "WITH body(data) AS (SELECT data FROM definition_records
            WHERE hash = (SELECT body FROM run_definitions WHERE run_id = ?1)),
         named(hash) AS (
            SELECT a.value ->> 1 FROM body, json_each(body.data, '$.artifacts') a
            UNION SELECT e.value FROM body, json_each(body.data, '$.evals') e
            UNION SELECT e.value FROM body, json_each(body.data, '$.relations') e)
         SELECT length(CAST(r.data AS BLOB)) + length(CAST(d.data AS BLOB)) +
                COALESCE((SELECT sum(length(CAST(q.data AS BLOB))) FROM requests q WHERE q.run_id = r.id), 0) +
                COALESCE((SELECT sum(length(CAST(data AS BLOB))) FROM body), 0) +
                COALESCE((SELECT sum(length(CAST(x.data AS BLOB))) FROM definition_records x JOIN named n ON n.hash = x.hash), 0)
         FROM runs r JOIN run_definitions d ON d.run_id = r.id WHERE r.id = ?1",
        [run],
        |row| row.get(0),
    )
    .unwrap()
}

async fn run_history(series: &mut Series) {
    const HISTORY_SIZES: [usize; 4] = [2, 4, 8, 16];
    let fixture = Fixture::new(8, 4, 4);
    fs::write(fixture.repo.join("history.txt"), "Unrelated content\n").unwrap();
    fs::write(
        fixture.repo.join(".artifactize/history.artf"),
        r#"artf history : files = {
          path = "history.txt"
          eval approve : human = { title = "Approve history" instruction = "Approve history." }
        }"#,
    )
    .unwrap();
    let history_seed = fixture.state.with_file_name("history-seed");
    let unrelated = Selection::Artifact {
        artifact_id: "history".parse().unwrap(),
    };
    let history_ids = fixture
        .finished_runs(
            &history_seed,
            &unrelated,
            HISTORY_SIZES.into_iter().max().unwrap(),
        )
        .await;
    let mut history = Vec::with_capacity(history_ids.len());
    for id in history_ids {
        history.push(store::read_run(&history_seed, id.as_str()).await.unwrap());
    }
    let selected = fixture.admit_plan(&Fixture::selection(1)).await;
    let admitted = store::read_run(&fixture.state, selected.as_str())
        .await
        .unwrap();

    for previous in HISTORY_SIZES {
        // Replay the same admitted Run in independent stores. Each adds a prefix of
        // the unrelated history, without inheriting effects of a previous replay.
        let state = fixture
            .state
            .with_file_name(format!("history-{previous:02}"));
        let receipts = Receipts::open(&state, &fixture.repo).await.unwrap();
        for view in &history[..previous] {
            seed_run(&receipts, &state, view).await;
        }
        let run = seed_run(&receipts, &state, &admitted).await;
        project::verify::execute_in(
            run,
            &receipts,
            CancellationToken::new(),
            Some(isolated_env()),
            None,
        )
        .await
        .unwrap();
        receipts.close().await.unwrap();
        let bytes = stored_bytes(&state, &selected) as f64;
        record(
            series,
            "scoped-plan",
            "R",
            previous,
            Sample(BTreeMap::from([("stored-bytes", bytes)])),
        );
    }
}

/// Bytes the state holds for the saved definitions of every Run.
fn definition_bytes(state: &Path) -> i64 {
    let db = rusqlite::Connection::open_with_flags(
        state.join(store::DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    db.query_row(
        "SELECT (SELECT coalesce(sum(length(CAST(data AS BLOB))),0) FROM run_definitions)
            + (SELECT coalesce(sum(length(CAST(data AS BLOB))),0) FROM definition_records)",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

async fn repeat_admission(series: &mut Series) {
    for workspace in WORKSPACE_SIZES {
        // An Artifact names a bounded number of parts, so the W declared Artifacts nest as a
        // tree under `whole`: node i has nodes i*PARTS+1 ..= i*PARTS+PARTS as its parts.
        // `selected` is declared by a macro call, so it comes last, where it has no parts.
        const PARTS: usize = 50;
        let fixture = Fixture::new(workspace - 1, 0, 1);
        let nodes: Vec<_> = std::iter::once("whole".to_owned())
            .chain((1..workspace - 1).map(|n| format!("member-{n}")))
            .chain(std::iter::once("selected".to_owned()))
            .collect();
        let parts = |node: usize| {
            nodes[(node * PARTS + 1).min(nodes.len())..(node * PARTS + PARTS + 1).min(nodes.len())]
                .join(", ")
        };
        let definitions = fixture.repo.join(".artifactize");
        for (node, name) in nodes.iter().enumerate().skip(1) {
            let parts = parts(node);
            if !parts.is_empty() {
                fs::write(
                    definitions.join(format!("{name}.artf")),
                    format!("artf {name} = {{ path = \"inputs/\" parts = [{parts}] }}"),
                )
                .unwrap();
            }
        }
        fs::write(
            definitions.join("whole.artf"),
            format!(
                r#"artf whole : files = {{
                  path = "inputs/"
                  parts = [{}]
                  eval approve : human = {{ title = "Approve the whole" instruction = "Approve @{{artf self}}." }}
                }}"#,
                parts(0)
            ),
        )
        .unwrap();
        assert_eq!(
            config::read_workspace_config(&fixture.repo)
                .unwrap()
                .artifacts
                .len(),
            workspace
        );
        let whole = Selection::Artifact {
            artifact_id: "whole".parse().unwrap(),
        };
        fixture.reserve(&whole).await;
        let before = definition_bytes(&fixture.state);
        fixture.reserve(&whole).await;
        let added = definition_bytes(&fixture.state) - before;
        record(
            series,
            "repeat-admission",
            "W",
            workspace,
            Sample(BTreeMap::from([("definition-bytes", added as f64)])),
        );
    }
}

async fn review_reads(series: &mut Series) {
    // Each admission saves this many unstarted Human requests, all matching the query.
    const PER_RUN: usize = 500;
    const REQUESTS: [usize; 4] = [2_000, 4_000, 8_000, 16_000];
    let fixture = Fixture::new(PER_RUN, PER_RUN - 1, 1);
    let selection = Fixture::selection(PER_RUN - 1);
    let query: crate::review::search::Query = "type:human".parse().unwrap();
    let query = query.for_live_repositories();
    let reviewer = "alice".parse().unwrap();
    let scoped = fixture.reserve(&selection).await;
    let history = Fixture::new(PER_RUN, PER_RUN - 1, 1);
    let mut saved = PER_RUN;
    let mut newest = scoped.clone();
    for requests in REQUESTS {
        while saved < requests {
            newest = history
                .reserve_in(&fixture.state, &selection, &VerifyOptions::default())
                .await;
            saved += PER_RUN;
        }
        let count = Count::start();
        let page = review::search::search(&fixture.state, &query, &reviewer, 0)
            .await
            .unwrap();
        record(series, "review-page", "Q", requests, count.finish());
        assert_eq!(page.requests.len(), review::search::PAGE);
        let count = Count::start();
        let found = review::search::count(&fixture.state, &query, &reviewer)
            .await
            .unwrap();
        record(series, "review-count", "Q", requests, count.finish());
        assert_eq!(found, requests as u64);

        for (action, repo, run, expected) in [
            ("request-list", None, None, &newest),
            (
                "request-list-repo",
                Some(fixture.repo.as_path()),
                None,
                &scoped,
            ),
            ("request-list-run", None, Some(&scoped), &scoped),
        ] {
            let count = Count::with_sql();
            let page = inspect::requests(&fixture.state, run, repo, inspect::DEFAULT_REQUEST_LIMIT)
                .await
                .unwrap();
            record(series, action, "Q", requests, count.finish());
            assert_eq!(page.len(), review::search::PAGE);
            assert!(
                page.iter()
                    .all(|view| &view.request.run_id == expected && view.definition.is_none())
            );
        }
    }
}

fn open_detail(fixture: &Fixture, graph: &live::Current, selected: &ArtifactName) {
    // The desktop's definition command answers from the shown node, copying what it shows:
    // its name, file, binding, target, parts and tools. Tools and Source read its sites.
    let node = graph.artifact(selected).unwrap();
    let definition = (
        node.name.to_string(),
        node.definition.clone(),
        node.binding
            .as_ref()
            .map(|binding| (binding.line, binding.macro_name.clone())),
        node.written_path.clone(),
        node.target_missing,
        node.parts
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        node.tools.clone(),
    );
    assert!(definition.1.ends_with("selected.artf"));
    assert_eq!(
        definition.2.and_then(|(_, name)| name).as_deref(),
        Some("reviewed!")
    );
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

async fn live_at_boundary() -> u64 {
    // The retention runtime has one blocking worker. A sample queued there runs
    // after prior blocking jobs have returned and released their task bookkeeping.
    tokio::task::spawn_blocking(|| LIVE.load(Relaxed))
        .await
        .unwrap()
}

async fn record_retained(
    series: &mut Series,
    operation: &'static str,
    mut measure: impl AsyncFnMut(usize) -> u64,
) {
    // Prime lazy executor and library state with the same action at the largest size.
    measure(*ACTION_COUNTS.last().unwrap()).await;
    for n in ACTION_COUNTS {
        // Keep the worst retained result at each size, including an intermittent leak.
        const TRIALS: usize = 5;
        let mut trials = [0; TRIALS];
        for trial in &mut trials {
            *trial = measure(n).await;
        }
        let bytes = trials.into_iter().max().unwrap();
        if trials.iter().any(|&trial| trial != bytes) {
            eprintln!("{operation}: retained-byte trials at N={n}: {trials:?}");
        }
        record(
            series,
            operation,
            "N",
            n,
            Sample(BTreeMap::from([("retained-bytes", bytes as f64)])),
        );
    }
}

async fn repeated_actions(series: &mut Series) {
    // Start the fixed worker and warm the sampler before taking any baseline.
    live_at_boundary().await;
    let fixture = Fixture::new(1_000, 1, 4);
    let selected: ArtifactName = "selected".parse().unwrap();
    let selection = Selection::Artifact {
        artifact_id: selected.clone(),
    };
    // All samples share one workspace and the same history, regardless of N.
    let runs = fixture
        .finished_runs(
            &fixture.state,
            &selection,
            1 + ACTION_COUNTS.last().unwrap(),
        )
        .await;
    let (initial, runs) = runs.split_first().unwrap();
    let place = live::Place::Folder(crate::platform::canonicalize(&fixture.repo).unwrap());
    let outline = live::outline(&fixture.repo).unwrap();

    record_retained(series, "detail-open", async |n| {
        let before = live_at_boundary().await;
        for _ in 0..n {
            open_detail(&fixture, &outline, &selected);
        }
        live_at_boundary().await.saturating_sub(before)
    })
    .await;

    // Include the current forecast and evidence in each trial's baseline: replacing
    // them should not retain an additional copy on any repetition.
    record_retained(series, "scope-check", async |n| {
        let mut graph = outline.clone();
        let checked = fixture.forecast(&selection, graph.sites.clone()).await;
        graph.merge_scope(checked);
        assert_ne!(
            graph.artifact(&selected).unwrap().plan,
            live::Plan::Unchecked
        );
        let before = live_at_boundary().await;
        for _ in 0..n {
            let checked = fixture.forecast(&selection, graph.sites.clone()).await;
            graph.merge_scope(checked);
        }
        live_at_boundary().await.saturating_sub(before)
    })
    .await;

    record_retained(series, "graph-run-finished", async |n| {
        let mut graph = outline.clone();
        apply_finished_run(&fixture, &place, &mut graph, initial).await;
        let before = live_at_boundary().await;
        for run in &runs[..n] {
            apply_finished_run(&fixture, &place, &mut graph, run).await;
        }
        live_at_boundary().await.saturating_sub(before)
    })
    .await;
}

fn isolated_env() -> Arc<BTreeMap<std::ffi::OsString, std::ffi::OsString>> {
    let mut env = crate::platform::environment::snapshot();
    env.retain(|key, _| {
        let name = key.to_string_lossy();
        !name.eq_ignore_ascii_case("ARTIFACTIZE_REMOTE")
            && !name.eq_ignore_ascii_case("ARTIFACTIZE_REMOTE_TOKEN")
            && !name.eq_ignore_ascii_case("ARTIFACTIZE_REMOTE_SHARE")
    });
    env.insert("ARTIFACTIZE_REMOTE".into(), "off".into());
    Arc::new(env)
}

fn contract() -> String {
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../project-specs/perf-complexity.md"
    ))
    .to_owned()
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

#[test]
#[ignore = "performance Runtime eval runs this benchmark on its own"]
fn synthetic_performance_contract() {
    let mut series = Series::new();
    let table = contract();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            cold_requests(&mut series).await;
            config_and_scope(&mut series).await;
            content(&mut series).await;
            run_history(&mut series).await;
            repeat_admission(&mut series).await;
            review_reads(&mut series).await;
            human_run_sizes(&mut series).await;
            human_total_requests_guard(&table).await;
        });

    // The earlier runtime has shut down. The retention trials need a stable worker
    // count and a drainable blocking queue, not the earlier work counters' default pool.
    // Keep the warmed worker alive longer than the entire Runtime eval timeout.
    const WORKER_KEEP_ALIVE: Duration = Duration::from_secs(3_600);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .thread_keep_alive(WORKER_KEEP_ALIVE)
        .build()
        .unwrap()
        .block_on(repeated_actions(&mut series));

    let failures = check(&table, &series);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

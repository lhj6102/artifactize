//! Temporary Desktop E2E timing. The hot path adds only static labels and clock readings to
//! a bounded memory buffer; the runner alone can ask for it after a scenario failed.

pub struct Phase {
    #[cfg(feature = "e2e-phase-trace")]
    id: u64,
    #[cfg(feature = "e2e-phase-trace")]
    label: &'static str,
}

impl Phase {
    pub fn begin(_label: &'static str) -> Self {
        #[cfg(feature = "e2e-phase-trace")]
        {
            let phase = Self {
                id: enabled::next(),
                label: _label,
            };
            phase.mark("begin");
            phase
        }
        #[cfg(not(feature = "e2e-phase-trace"))]
        Self {}
    }

    pub fn mark(&self, _step: &'static str) {
        #[cfg(feature = "e2e-phase-trace")]
        enabled::mark(self.id, self.label, _step);
    }
}

/// Called once during daemon shutdown. Without the exact fixture's request, nothing is written.
pub fn flush_failed_fixture() {
    #[cfg(feature = "e2e-phase-trace")]
    enabled::flush();
}

#[cfg(feature = "e2e-phase-trace")]
mod enabled {
    use std::{
        collections::VecDeque,
        fs::{self, OpenOptions},
        io::{self, BufWriter, Write},
        path::PathBuf,
        sync::{
            Mutex, OnceLock,
            atomic::{AtomicU64, Ordering},
        },
        time::SystemTime,
    };

    /// All active phases and requests of the isolated scenario fit in this bounded buffer.
    const CAPACITY: usize = 768;
    type Event = (u128, u64, &'static str, &'static str);

    struct Trace {
        request: PathBuf,
        next: AtomicU64,
        events: Mutex<VecDeque<Event>>,
    }

    fn enabled() -> Option<&'static Trace> {
        static TRACE: OnceLock<Option<Trace>> = OnceLock::new();
        TRACE
            .get_or_init(|| {
                let request = super::super::environment::var("ARTIFACTIZE_E2E_ACP_TRACE")
                    .map(PathBuf::from)?;
                request.is_absolute().then(|| Trace {
                    request,
                    next: AtomicU64::new(1),
                    events: Mutex::new(VecDeque::with_capacity(CAPACITY)),
                })
            })
            .as_ref()
    }

    pub(super) fn next() -> u64 {
        enabled().map_or(0, |trace| trace.next.fetch_add(1, Ordering::Relaxed))
    }

    fn now() -> u128 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    }

    pub(super) fn mark(id: u64, phase: &'static str, step: &'static str) {
        if let Some(trace) = enabled() {
            let mut events = trace.events.lock().expect("phase timing buffer");
            if events.len() == CAPACITY {
                events.pop_front();
            }
            events.push_back((now(), id, phase, step));
        }
    }

    pub(super) fn flush() {
        if let Some(trace) = enabled() {
            let _ = trace.flush();
        }
    }

    impl Trace {
        fn flush(&self) -> io::Result<()> {
            let failing_at = fs::read_to_string(&self.request)?
                .trim()
                .parse::<u128>()
                .map_err(io::Error::other)?;
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.request.with_extension("trace"))?;
            let mut output = BufWriter::new(file);
            writeln!(
                output,
                "failure at {failing_at}; captured at {}; UTC epoch ms",
                now()
            )?;
            for (at, id, phase, step) in &*self.events.lock().expect("phase timing buffer") {
                writeln!(output, "{at} {id} {phase}: {step}")?;
            }
            output.flush()
        }
    }
}

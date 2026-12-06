//! Temporary phase-only diagnostics for the native Desktop E2E candidate.
//! No prompt, output, path, argument or credential is accepted as a trace field.

/// A phase that may stop on an error or cancellation. Release builds built without the
/// E2E feature compile these markers away.
#[must_use]
pub struct Phase {
    #[cfg(feature = "e2e-trace")]
    label: &'static str,
    #[cfg(feature = "e2e-trace")]
    id: u64,
    #[cfg(feature = "e2e-trace")]
    completed: bool,
}

impl Phase {
    pub fn begin(_label: &'static str) -> Self {
        #[cfg(feature = "e2e-trace")]
        {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let phase = Self {
                label: _label,
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                completed: false,
            };
            phase.mark("begin");
            phase
        }
        #[cfg(not(feature = "e2e-trace"))]
        Self {}
    }

    pub fn mark(&self, _step: &'static str) {
        #[cfg(feature = "e2e-trace")]
        emit(self.id, self.label, _step);
    }

    pub fn io_error(&self, error: &std::io::Error) {
        self.mark(match error.kind() {
            std::io::ErrorKind::PermissionDenied => "permission denied",
            std::io::ErrorKind::NotFound => "input not found",
            std::io::ErrorKind::InvalidData => "invalid input data",
            std::io::ErrorKind::TimedOut => "I/O deadline",
            _ => "other I/O error",
        });
    }

    pub fn done(self) {
        #[cfg(feature = "e2e-trace")]
        {
            let mut phase = self;
            phase.completed = true;
            phase.mark("done");
        }
    }
}

#[cfg(feature = "e2e-trace")]
impl Drop for Phase {
    fn drop(&mut self) {
        if !self.completed {
            self.mark("left before completion");
        }
    }
}

#[cfg(feature = "e2e-trace")]
fn emit(id: u64, phase: &'static str, step: &'static str) {
    use std::{fs::OpenOptions, io::Write, path::PathBuf, sync::OnceLock, time::SystemTime};
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    let Some(path) = PATH
        .get_or_init(|| super::environment::var("ARTIFACTIZE_E2E_ACP_TRACE").map(PathBuf::from))
    else {
        return;
    };
    let ms = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    if let Ok(mut file) = OpenOptions::new().append(true).open(path) {
        // One append per record, also when the fixture writes its own records to this file.
        let _ = file.write_all(
            format!("{ms} {} acp {id} {phase}: {step}\n", std::process::id()).as_bytes(),
        );
    }
}

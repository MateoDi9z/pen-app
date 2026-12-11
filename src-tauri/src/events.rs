use crate::engine::{Conflict, Progress};
use crate::setup::SetupStatus;
use serde::{Deserialize, Serialize};

pub trait Sink: Send + Sync + 'static {
    fn emit(&self, ev: Event);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RepoKey {
    pub project: String,
    pub repo: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Bring,
    Return { use_mac: bool },
    Clean,
    /// Vault: el `RepoKey` lleva el id del proyecto y `repo` vacío.
    Archive,
    Restore,
    VaultRetry,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct JobInfo {
    pub id: u64,
    pub kind: JobKind,
    pub repo: RepoKey,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JobResult {
    Ok,
    Conflicts { conflicts: Vec<Conflict> },
    Error { message: String },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Progress { job: JobInfo, progress: Progress },
    JobStarted { job: JobInfo },
    JobFinished { job: JobInfo, result: JobResult },
    QueueChanged { queue: Vec<JobInfo> },
    ReposChanged,
    Notice { message: String },
    SetupStatus { repo: RepoKey, status: SetupStatus },
    SetupLog { repo: RepoKey, lines: Vec<String> },
    DriveChanged,
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    pub struct FakeSink(pub Mutex<Vec<Event>>, pub Condvar);

    impl Sink for FakeSink {
        fn emit(&self, ev: Event) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).push(ev);
            self.1.notify_all();
        }
    }

    impl FakeSink {
        pub fn events(&self) -> Vec<Event> {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        /// Espera hasta que `pred` valga sobre los eventos o venza `timeout`; sin dormir a ciegas.
        pub fn wait_until(&self, timeout: Duration, pred: impl Fn(&[Event]) -> bool) -> bool {
            let end = Instant::now() + timeout;
            let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
            while !pred(&g) {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return false;
                }
                g = self.1.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
            }
            true
        }
    }
}

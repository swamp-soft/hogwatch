//! A bounded, per-user cooperative queue. It stores short task IDs and
//! estimates, never commands, and never starts or stops a workload.
mod capacity;
mod cli;
mod store;
#[cfg(test)]
mod tests;

use crate::clock::{SystemTime, UNIX_EPOCH};
use crate::model::Frame;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub use capacity::{Available, Capacity, Demand, DemandUpdate, Estimate, SlotComparison};
pub use cli::{HELP, run};
pub use store::{Snapshot, Store};

const MAX_TASKS: usize = 128;
const DEFAULT_TTL: u32 = 300;
const MAX_SEQUENCE: u64 = (1u64 << 53) - 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub number: u64,
    pub worker: String,
    pub expires_unix_ms: u64,
    pub ttl: u32,
    pub progress: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: u64,
    pub task: String,
    pub demand: Demand,
    pub lease: Option<Lease>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Queue {
    version: u8,
    next: u64,
    jobs: Vec<Job>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            version: 1,
            next: 1,
            jobs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    Add {
        task: String,
        demand: Demand,
    },
    Edit {
        task: String,
        id: Option<u64>,
        name: Option<String>,
        cost: DemandUpdate,
    },
    Claim {
        task: Option<String>,
        /// Require this revision of the named waiting task.
        id: Option<u64>,
        worker: String,
        ttl: u32,
    },
    Renew {
        task: String,
        lease: u64,
        progress: Option<u8>,
        ttl: Option<u32>,
    },
    Release {
        task: String,
        lease: u64,
    },
    Finish {
        task: String,
        lease: u64,
    },
    Cancel {
        task: String,
        id: Option<u64>,
    },
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Rejection {
    Invalid,
    Duplicate,
    Full,
    Missing,
    Conflict,
    Empty,
    Busy(&'static str),
    Unknown(&'static str),
}

impl Rejection {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Invalid => "invalid_request",
            Self::Duplicate => "duplicate_task",
            Self::Full => "queue_full",
            Self::Missing => "no_such_task",
            Self::Conflict => "claim_or_task_changed",
            Self::Empty => "no_waiting_tasks",
            Self::Busy(key) | Self::Unknown(key) => key,
        }
    }
}

pub fn valid_id(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn valid_ttl(n: u32) -> bool {
    (10..=86_400).contains(&n)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl Snapshot {
    /// The bounded agent report deliberately excludes even user-supplied
    /// task and worker IDs. Full queue metadata belongs to --queue status.
    pub(crate) fn summary(&self, frame: &Frame) -> serde_json::Value {
        let cap = Capacity::from_frame(frame, &self.queue);
        let active = self.queue.active();
        serde_json::json!({
            "status": "ok",
            "waiting": self.queue.jobs.len() - active,
            "claimed": active,
            "estimate": cap.estimate(Demand::default()),
            "slots":cap.compare(Demand::default()),
            "available": cap.available,
        })
    }
}

impl Queue {
    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    pub fn active(&self) -> usize {
        self.jobs.iter().filter(|j| j.lease.is_some()).count()
    }

    fn valid(&self) -> bool {
        let mut ids = BTreeSet::new();
        let mut tasks = BTreeSet::new();
        self.version == 1
            && (1..=MAX_SEQUENCE).contains(&self.next)
            && self.jobs.len() <= MAX_TASKS
            && self.jobs.iter().all(|j| {
                (1..self.next).contains(&j.id)
                    && ids.insert(j.id)
                    && valid_id(&j.task)
                    && tasks.insert(&j.task)
                    && j.demand.valid()
                    && j.lease.as_ref().is_none_or(|l| {
                        l.number > j.id
                            && l.number < self.next
                            && ids.insert(l.number)
                            && valid_id(&l.worker)
                            && valid_ttl(l.ttl)
                            && l.progress <= 100
                            && (1..=MAX_SEQUENCE).contains(&l.expires_unix_ms)
                    })
            })
    }

    fn sequence(&mut self) -> Result<u64, Rejection> {
        if self.next >= MAX_SEQUENCE {
            return Err(Rejection::Full);
        }
        let n = self.next;
        self.next += 1;
        Ok(n)
    }

    /// Expired work rejoins the tail, behind tasks which were already waiting.
    /// Reassign a fresh ID so even a stale pending-task confirmation cannot
    /// cancel a job that has since been claimed and returned.
    fn expire(&mut self, now: u64) -> Result<(), Rejection> {
        let mut i = 0;
        // Visit the original jobs once, keeping their relative order even
        // when several workers time out between snapshots.
        for _ in 0..self.jobs.len() {
            if self.jobs[i]
                .lease
                .as_ref()
                .is_some_and(|l| l.expires_unix_ms <= now)
            {
                self.requeue(i)?;
            } else {
                i += 1;
            }
        }
        Ok(())
    }

    fn requeue(&mut self, index: usize) -> Result<Job, Rejection> {
        let id = self.sequence()?;
        let mut job = self.jobs.remove(index);
        job.id = id;
        job.lease = None;
        self.jobs.push(job.clone());
        Ok(job)
    }

    fn find(&self, task: &str) -> Result<usize, Rejection> {
        self.jobs
            .iter()
            .position(|j| j.task == task)
            .ok_or(Rejection::Missing)
    }

    fn owned(&self, task: &str, lease: u64) -> Result<usize, Rejection> {
        let i = self.find(task)?;
        if self.jobs[i].lease.as_ref().map(|l| l.number) == Some(lease) {
            Ok(i)
        } else {
            Err(Rejection::Conflict)
        }
    }

    fn waiting(&self, task: &str, id: Option<u64>) -> Result<usize, Rejection> {
        let i = self.find(task)?;
        if self.jobs[i].lease.is_some() || id.is_some_and(|n| self.jobs[i].id != n) {
            return Err(Rejection::Conflict);
        }
        Ok(i)
    }

    /// Unnamed claims select the first waiting task that fits. Explicit
    /// claims are for cooperating workers assigned a specific task.
    fn candidate(
        &self,
        task: Option<&str>,
        id: Option<u64>,
        cap: &Capacity,
    ) -> Result<usize, Rejection> {
        let check = |i: usize| {
            let estimate = cap.estimate(self.jobs[i].demand);
            match estimate.slots {
                Some(0) => Err(Rejection::Busy(estimate.limiting)),
                None => Err(Rejection::Unknown(estimate.limiting)),
                Some(_) => Ok(i),
            }
        };
        if let Some(task) = task {
            // Check the revision and the budget under the same writer lock.
            return check(self.waiting(task, id)?);
        }
        if id.is_some() {
            return Err(Rejection::Invalid);
        }
        let mut first_block = None;
        for (i, job) in self.jobs.iter().enumerate() {
            if job.lease.is_some() {
                continue;
            }
            match check(i) {
                Ok(i) => return Ok(i),
                Err(reason) => first_block.get_or_insert(reason),
            };
        }
        Err(first_block.unwrap_or(Rejection::Empty))
    }

    fn apply(&mut self, action: Action, now: u64, f: Option<&Frame>) -> Result<Job, Rejection> {
        match action {
            Action::Add { task, demand } => {
                if !valid_id(&task) || !demand.valid() {
                    return Err(Rejection::Invalid);
                }
                if self.find(&task).is_ok() {
                    return Err(Rejection::Duplicate);
                }
                if self.jobs.len() >= MAX_TASKS {
                    return Err(Rejection::Full);
                }
                let job = Job {
                    id: self.sequence()?,
                    task,
                    demand,
                    lease: None,
                };
                self.jobs.push(job.clone());
                Ok(job)
            }
            Action::Edit {
                task,
                id,
                name,
                cost,
            } => {
                let i = self.waiting(&task, id)?;
                if name.is_none() && cost == DemandUpdate::default() {
                    return Err(Rejection::Invalid);
                }
                let name = name.unwrap_or_else(|| task.clone());
                let demand = cost.apply(self.jobs[i].demand).ok_or(Rejection::Invalid)?;
                if !valid_id(&name) {
                    return Err(Rejection::Invalid);
                }
                if name != task && self.find(&name).is_ok() {
                    return Err(Rejection::Duplicate);
                }
                if name != task || demand != self.jobs[i].demand {
                    // Preserve queue position. A new revision invalidates any
                    // edit or cancel dialog opened before this change.
                    let revision = self.sequence()?;
                    self.jobs[i] = Job {
                        task: name,
                        id: revision,
                        demand,
                        lease: None,
                    };
                }
                Ok(self.jobs[i].clone())
            }
            Action::Claim {
                task,
                id,
                worker,
                ttl,
            } => {
                if !valid_id(&worker) || !valid_ttl(ttl) {
                    return Err(Rejection::Invalid);
                }
                let cap = Capacity::from_frame(f.ok_or(Rejection::Unknown("sample"))?, self);
                let i = self.candidate(task.as_deref(), id, &cap)?;
                let number = self.sequence()?;
                self.jobs[i].lease = Some(Lease {
                    number,
                    worker,
                    ttl,
                    progress: 0,
                    expires_unix_ms: now + u64::from(ttl) * 1000,
                });
                Ok(self.jobs[i].clone())
            }
            Action::Renew {
                task,
                lease,
                progress,
                ttl,
            } => {
                let i = self.owned(&task, lease)?;
                let l = self.jobs[i].lease.as_mut().ok_or(Rejection::Conflict)?;
                let ttl = ttl.unwrap_or(l.ttl);
                let progress = progress.unwrap_or(l.progress);
                if !valid_ttl(ttl) || !(l.progress..=100).contains(&progress) {
                    return Err(Rejection::Invalid);
                }
                l.progress = progress;
                l.ttl = ttl;
                l.expires_unix_ms = now + u64::from(ttl) * 1000;
                Ok(self.jobs[i].clone())
            }
            Action::Release { task, lease } => self.requeue(self.owned(&task, lease)?),
            Action::Finish { task, lease } => {
                let i = self.owned(&task, lease)?;
                Ok(self.jobs.remove(i))
            }
            Action::Cancel { task, id } => {
                let i = self.waiting(&task, id)?;
                Ok(self.jobs.remove(i))
            }
        }
    }
}

//! The table from target IDs to processes.
//!
//! An ID is usable only while `current` maps its process to it. [`Registry::resolve`] is the only
//! way from an ID to a process, so that one check covers every replaced and every ended process.

use std::collections::HashMap;

use overclock_protocol::ids::{RuntimeCookie, TargetId, WorkspaceId};
use overclock_protocol::units::TargetGeneration;
use overclock_protocol::worker::{Bind, DiscoveredProcess, FaultCode, Probe, ProcessIdentity};

use super::{Availability, Target, TargetError};

/// The most targets that the engine remembers. It bounds the memory of a daemon that runs for days.
pub(super) const MAX_TARGETS: usize = 4096;

/// Names one process in one workspace. Each workspace has its own ID for the same process.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    /// The workspace that found the process.
    workspace: WorkspaceId,
    /// The process.
    process: ProcessIdentity,
}

/// What the engine knows about one target.
struct Entry {
    /// The process of the target. It never changes.
    key: Key,
    /// The generation of the target. It never changes.
    generation: TargetGeneration,
    /// The runtime instance, when a worker learned it. After that it never changes.
    cookie: Option<RuntimeCookie>,
    /// The latest name.
    name: String,
    /// The latest answer of the runtime.
    availability: Availability,
    /// The value of [`Registry::clock`] when a worker last saw the process.
    seen: u64,
}

impl Entry {
    /// Returns false when both cookies are known and differ.
    ///
    /// An unknown cookie proves nothing. The worker compares it again in `bind`.
    fn can_be(&self, cookie: Option<&RuntimeCookie>) -> bool {
        // `zip` gives a pair only when both values exist.
        self.cookie
            .as_ref()
            .zip(cookie)
            .is_none_or(|(known, found)| known == found)
    }
}

/// The known targets of all workspaces.
#[derive(Default)]
pub(super) struct Registry {
    /// Every target by its ID, also those whose process ended.
    targets: HashMap<TargetId, Entry>,
    /// The one usable ID of each process. It never has more entries than `targets`.
    current: HashMap<Key, TargetId>,
    /// Counts the observations. It gives an order without a system clock, which can go back.
    clock: u64,
    /// The number of generations that the engine gave out. They are never used again.
    generations: u64,
}

impl Registry {
    /// Stores an answer of a worker and returns the target of the process.
    ///
    /// The process gets a new ID and generation when the workspace does not know it, when its
    /// runtime instance is a different one, or when a worker reported that its target ended.
    ///
    /// # Errors
    ///
    /// Returns [`TargetError::NoRandomBytes`] when the operating system gives no random bytes.
    pub(super) fn observe(
        &mut self,
        workspace: &WorkspaceId,
        found: DiscoveredProcess,
    ) -> Result<Target, TargetError> {
        let (cookie, availability) = match found.probe {
            Probe::Ready {
                runtime_version,
                runtime_cookie,
            } => (
                Some(runtime_cookie),
                Availability::Ready { runtime_version },
            ),
            Probe::Unavailable { code, message } => {
                (None, Availability::Unavailable { code, message })
            }
        };
        let key = Key {
            workspace: workspace.clone(),
            process: found.process,
        };
        self.clock += 1;

        // The clone ends the borrow of `current`, so that the code below can change the registry.
        let known = self.current.get(&key).cloned();
        if let Some(id) = known
            && let Some(entry) = self.targets.get_mut(&id)
            && entry.can_be(cookie.as_ref())
        {
            entry.name = found.name;
            entry.availability = availability;
            entry.seen = self.clock;
            // Keep a known cookie. `take` moves it out of the entry without a copy.
            entry.cookie = entry.cookie.take().or(cookie);
            return Ok(describe(&id, entry));
        }

        let id = new_id()?;
        self.make_room();
        self.generations += 1;
        let entry = Entry {
            key: key.clone(),
            generation: TargetGeneration::new(self.generations).expect("fewer than 2^53 targets"),
            cookie,
            name: found.name,
            availability,
            seen: self.clock,
        };
        let target = describe(&id, &entry);
        // This also takes the process away from the ID that it had.
        self.current.insert(key, id.clone());
        self.targets.insert(id, entry);
        Ok(target)
    }

    /// Returns the `bind` command content for a usable target ID.
    ///
    /// # Errors
    ///
    /// Returns [`TargetError::NotFound`] when the workspace does not have the ID, and
    /// `target_exited` when the process of the ID ended or was replaced.
    pub(super) fn resolve(
        &self,
        workspace: &WorkspaceId,
        id: &TargetId,
    ) -> Result<Bind, TargetError> {
        // The same error for both cases does not tell that another workspace has the ID.
        let entry = self
            .targets
            .get(id)
            .filter(|entry| entry.key.workspace == *workspace)
            .ok_or(TargetError::NotFound)?;
        if self.current.get(&entry.key) != Some(id) {
            return Err(exited());
        }
        Ok(Bind {
            target_id: id.clone(),
            generation: entry.generation,
            process: entry.key.process.clone(),
            runtime_cookie: entry.cookie.clone(),
        })
    }

    /// Stores the runtime instance that a worker attached to.
    ///
    /// Another discovery can change the registry while a worker attaches, so this checks the ID
    /// again.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`resolve`](Self::resolve), and `target_exited` when the target has
    /// another runtime instance.
    pub(super) fn confirm(
        &mut self,
        workspace: &WorkspaceId,
        id: &TargetId,
        cookie: &RuntimeCookie,
    ) -> Result<(), TargetError> {
        self.resolve(workspace, id)?;
        let entry = self.targets.get_mut(id).ok_or(TargetError::NotFound)?;
        if !entry.can_be(Some(cookie)) {
            // The caller reads this error as final, so the ID must not work again.
            self.retire(id);
            return Err(exited());
        }
        self.clock += 1;
        entry.cookie = Some(cookie.clone());
        entry.seen = self.clock;
        Ok(())
    }

    /// Makes an ID unusable for good, because its process ended or was replaced.
    pub(super) fn retire(&mut self, id: &TargetId) {
        if let Some(entry) = self.targets.get(id)
            // The process can have a newer ID, which must stay usable.
            && self.current.get(&entry.key) == Some(id)
        {
            self.current.remove(&entry.key);
        }
    }

    /// Returns the number of targets and the number of usable ones.
    #[cfg(test)]
    pub(super) fn len(&self) -> (usize, usize) {
        (self.targets.len(), self.current.len())
    }

    /// Drops the target that no worker saw for the longest time when the registry is full.
    ///
    /// The search reads all targets. That is at most [`MAX_TARGETS`] small steps, and only for a
    /// new target.
    fn make_room(&mut self) {
        if self.targets.len() < MAX_TARGETS {
            return;
        }
        let oldest = self
            .targets
            .iter()
            .min_by_key(|(_, entry)| entry.seen)
            .map(|(id, _)| id.clone());
        if let Some(id) = oldest {
            self.retire(&id);
            self.targets.remove(&id);
        }
    }
}

/// Copies the parts of a target that can leave this module.
fn describe(id: &TargetId, entry: &Entry) -> Target {
    Target {
        id: id.clone(),
        generation: entry.generation,
        name: entry.name.clone(),
        pid: entry.key.process.pid,
        availability: entry.availability.clone(),
    }
}

/// The error for an ID whose process ended or was replaced.
fn exited() -> TargetError {
    TargetError::Refused {
        code: FaultCode::TargetExited,
        message: "The process of this target ended or was replaced. Find the processes again."
            .to_owned(),
    }
}

/// Creates an ID from 128 random bits, so that a client cannot guess the ID of another workspace.
fn new_id() -> Result<TargetId, TargetError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| TargetError::NoRandomBytes)?;
    // `{:032x}` writes the number as 32 lower-case hexadecimal digits with leading zeros.
    let text = format!("tgt_{:032x}", u128::from_ne_bytes(bytes));
    Ok(TargetId::new(text).expect("the prefix and the digits are valid in an ID"))
}

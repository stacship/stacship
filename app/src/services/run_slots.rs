//! Limits how many runs are active at once in this process, and keeps one project's agents from taking all of it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// How many runs of each project are active in this process.
#[derive(Clone, Debug)]
pub struct RunSlots {
    total: usize,
    /// Slots that only a project without an active run gets, so that busy projects can't take them all.
    reserved: usize,
    taken: Arc<Mutex<HashMap<u64, usize>>>,
}

impl RunSlots {
    pub fn new(total: usize, reserved: usize) -> Self {
        Self {
            total,
            reserved,
            taken: Arc::default(),
        }
    }

    /// A slot for one active run of a project that can have `most` of them. `None` when it or the process has no more.
    pub fn take(&self, project: u64, most: usize) -> Option<RunSlot> {
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let own = taken.get(&project).copied().unwrap_or_default();
        let free = self.total.saturating_sub(taken.values().sum());
        let kept = if own == 0 { 0 } else { self.reserved };
        if own >= most || free <= kept {
            return None;
        }
        taken.insert(project, own + 1);

        Some(RunSlot {
            project,
            slots: self.clone(),
        })
    }
}

/// Free again when dropped.
#[derive(Debug)]
pub struct RunSlot {
    project: u64,
    slots: RunSlots,
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        let mut taken = self.slots.taken.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = taken.get_mut(&self.project) {
            *count -= 1;
            if *count == 0 {
                taken.remove(&self.project);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_gets_its_slots_back_and_others_keep_theirs() {
        let slots = RunSlots::new(3, 0);
        let first = slots.take(1, 2).unwrap();
        let _second = slots.take(1, 2).unwrap();
        assert!(slots.take(1, 2).is_none());
        let other = slots.take(2, 2).unwrap();
        assert!(slots.take(3, 2).is_none(), "the process is full");

        drop(first);
        drop(other);
        assert!(slots.take(1, 2).is_some());
        assert_eq!(slots.taken.lock().unwrap().len(), 1);
    }

    #[test]
    fn busy_projects_leave_slots_for_the_others() {
        let slots = RunSlots::new(8, 2);
        let busy: Vec<_> = (0..20).filter_map(|turn| slots.take(turn % 2, 5)).collect();
        assert_eq!(busy.len(), 6);

        let _third = slots.take(3, 5).unwrap();
        assert!(slots.take(3, 5).is_none());
        let _fourth = slots.take(4, 5).unwrap();
        assert!(slots.take(5, 5).is_none(), "the process is full");
    }
}

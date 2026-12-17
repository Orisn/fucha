//! Offline reordering of the two existing owned file queues. No execution side effects.
use super::{
    Core, Profile, fail,
    wire::{self, QueueEdit, QueueMove},
};
use mdm_core::{model::Status, queue::Queue};
use serde_json::{Value, json};
use std::time::Instant;

fn reordered(queues: &[Queue], req: &QueueEdit) -> Result<Vec<Queue>, &'static str> {
    let index = queues
        .iter()
        .position(|q| q.name == req.name)
        .ok_or("unknown-queue")?;
    if queues[index].running
        || queues
            .iter()
            .any(|q| q.running && q.items.contains(&req.id))
    {
        return Err("queue-running");
    }
    let mut next = queues.to_vec();
    let at = next[index].items.iter().position(|id| *id == req.id);
    match req.change {
        QueueMove::Append if at.is_none() => {
            for q in &mut next {
                q.items.retain(|id| *id != req.id);
            }
            next[index].items.push(req.id);
        }
        QueueMove::Append => return Err("already-in-queue"),
        QueueMove::Detach => {
            let pos = at.ok_or("not-in-queue")?;
            next[index].items.remove(pos);
        }
        QueueMove::Earlier => {
            let pos = at.ok_or("not-in-queue")?;
            if pos == 0 {
                return Err("queue-at-edge");
            }
            next[index].items.swap(pos, pos - 1);
        }
        QueueMove::Later => {
            let pos = at.ok_or("not-in-queue")?;
            if pos + 1 >= next[index].items.len() {
                return Err("queue-at-edge");
            }
            next[index].items.swap(pos, pos + 1);
        }
    };
    Ok(next)
}
pub(super) fn apply(profile: &Profile, core: &mut Core, req: QueueEdit) -> Value {
    if !(1..wire::TORRENT_FIRST).contains(&req.id) {
        return fail("queue-file-only");
    }
    let Some(item) = core.items.iter().find(|i| i.id == req.id) else {
        return fail("queue-missing-file");
    };
    if item.live.is_some() || item.status == Status::Downloading {
        return fail("queue-running");
    }
    if req.change == QueueMove::Append && item.status == Status::Complete {
        return fail("queue-complete");
    }
    let next = match reordered(&core.queues, &req) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let prior = std::mem::replace(&mut core.queues, next);
    if profile.save(core).is_err() {
        core.queues = prior;
        return fail("queue-not-saved");
    }
    core.dirty = false;
    core.last_save = Instant::now();
    json!({"saved":true})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> Vec<Queue> {
        let mut a = Queue::new("Main", false);
        let mut b = Queue::new("Sync", true);
        a.items = vec![10, 11, 12];
        b.items = vec![20];
        vec![a, b]
    }
    fn change(id: u64, name: &str, change: QueueMove) -> QueueEdit {
        QueueEdit {
            id,
            name: name.into(),
            change,
        }
    }
    #[test]
    fn moving_to_other_queue_never_starts_or_duplicates_a_file() {
        let before = state();
        let after = reordered(&before, &change(12, "Sync", QueueMove::Append)).unwrap();
        assert_eq!(after[0].items, [10, 11]);
        assert_eq!(after[1].items, [20, 12]);
        assert!(after.iter().all(|q| !q.running));
        assert_eq!(before[0].items, [10, 11, 12]);
    }
    #[test]
    fn reorders_and_detaches_by_stable_identity_and_rejects_borders() {
        let before = state();
        let middle = reordered(&before, &change(12, "Main", QueueMove::Earlier)).unwrap();
        assert_eq!(middle[0].items, [10, 12, 11]);
        let after = reordered(&middle, &change(12, "Main", QueueMove::Detach)).unwrap();
        assert_eq!(after[0].items, [10, 11]);
        assert_eq!(
            reordered(&before, &change(10, "Main", QueueMove::Earlier)).unwrap_err(),
            "queue-at-edge"
        );
    }
    #[test]
    fn an_active_source_or_target_prevents_reordering() {
        let mut before = state();
        before[1].running = true;
        assert_eq!(
            reordered(&before, &change(12, "Sync", QueueMove::Append)).unwrap_err(),
            "queue-running"
        );
        assert_eq!(
            reordered(&before, &change(20, "Main", QueueMove::Append)).unwrap_err(),
            "queue-running"
        );
        assert!(reordered(&before, &change(11, "Main", QueueMove::Earlier)).is_ok());
    }
}

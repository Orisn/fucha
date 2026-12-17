//! Owned file-queue schedule preferences. The actual ticking stays in MDM Core.
//! This API can express time and retry limits only, never OS wake/exit/etc.
use super::{
    Core, Profile, fail, profile,
    wire::{QueuePlan, QueuePlanSave},
};
use mdm_core::queue::{Queue, Schedule};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read as _},
    path::PathBuf,
};

const NAME: &str = "queue-schedules-v1.json";
const MAX: u64 = 4096;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    plans: Vec<QueuePlanSave>,
}
pub struct Plans {
    data: PathBuf,
    state: Stored,
}
fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn allowed(p: &QueuePlan) -> bool {
    let times = p.start.is_none_or(|n| n < 1440)
        && p.stop.is_none_or(|n| n < 1440)
        && match (p.start, p.stop) {
            (None, Some(_)) => false,
            (Some(a), Some(b)) => a < b,
            _ => true,
        };
    times
        && (p.start.is_none() || p.days.iter().any(|b| *b))
        && p.retries.is_none_or(|r| (1..=10).contains(&r))
}
fn convert(p: &QueuePlan) -> Schedule {
    fn hms(min: u16) -> (u8, u8, u8) {
        ((min / 60) as u8, (min % 60) as u8, 0)
    }
    Schedule {
        start_at: p.start.map(hms),
        stop_at: p.stop.map(hms),
        days: p.days,
        retries: p.retries.map(u32::from),
        ..Default::default()
    }
}
impl Plans {
    pub(super) fn open(profile: &Profile, core: &mut Core) -> io::Result<Self> {
        let data = profile.data.clone();
        let path = data.join(NAME);
        let state = match profile::regular_or_missing(&path)? {
            None => Stored {
                version: 1,
                plans: Vec::new(),
            },
            Some(meta) if meta.len() <= MAX => {
                let mut bytes = Vec::new();
                fs::File::open(path)?
                    .take(MAX + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > MAX {
                    return Err(bad());
                }
                serde_json::from_slice(&bytes).map_err(io::Error::other)?
            }
            Some(_) => return Err(bad()),
        };
        let mut used = HashSet::new();
        if state.version != 1
            || state.plans.len() > core.queues.len()
            || state.plans.iter().any(|p| {
                !core.queues.iter().any(|q| q.name == p.name)
                    || !used.insert(&p.name)
                    || !allowed(&p.plan)
            })
        {
            return Err(bad());
        }
        // This mutates the existing schedules only after the whole sidecar validates.
        let plans = Self { data, state };
        plans.install(&mut core.queues);
        Ok(plans)
    }
    fn install(&self, queues: &mut [Queue]) {
        for q in queues {
            if let Some(entry) = self.state.plans.iter().find(|p| p.name == q.name) {
                q.schedule = convert(&entry.plan);
            } else {
                q.schedule = Schedule::default();
            }
        }
    }
    pub(super) fn read(&self, name: &str, core: &Core) -> Value {
        if !core.queues.iter().any(|q| q.name == name) {
            return fail("unknown-queue");
        }
        let plan = self
            .state
            .plans
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.plan.clone())
            .unwrap_or(QueuePlan {
                days: [true; 7],
                ..Default::default()
            });
        json!({"plan":plan})
    }
    pub(super) fn save(&mut self, entry: QueuePlanSave, core: &mut Core) -> Value {
        if !allowed(&entry.plan) {
            return fail("queue-plan-invalid");
        }
        let Some(q) = core.queues.iter().find(|q| q.name == entry.name) else {
            return fail("unknown-queue");
        };
        if q.running {
            return fail("queue-running");
        }
        let mut edit = self.state.clone();
        edit.plans.retain(|p| p.name != entry.name);
        edit.plans.push(entry);
        let p = self.data.join(NAME);
        let result = (|| -> io::Result<()> {
            profile::regular_or_missing(&p)?;
            let bytes = serde_json::to_vec(&edit).map_err(io::Error::other)?;
            if bytes.len() as u64 > MAX {
                return Err(bad());
            }
            mdm_ipc::private_write(&p, &bytes)
        })();
        if result.is_err() {
            return fail("queue-plan-save");
        }
        self.state = edit;
        self.install(&mut core.queues);
        json!({"saved":true})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedule_is_positive_and_same_day_and_disables_os_actions() {
        let draft = QueuePlan {
            start: Some(1320),
            stop: Some(1380),
            days: [true; 7],
            retries: Some(3),
        };
        assert!(allowed(&draft));
        let schedule = convert(&draft);
        assert_eq!(schedule.start_at, Some((22, 0, 0)));
        assert_eq!(schedule.stop_at, Some((23, 0, 0)));
        assert_eq!(schedule.retries, Some(3));
        assert!(
            !schedule.wake
                && !schedule.start_on_startup
                && !schedule.hang_up
                && !schedule.exit_when_done
                && !schedule.force_close
        );
        assert!(schedule.open_when_done.is_none() && schedule.turn_off.is_none());
        assert!(!allowed(&QueuePlan {
            stop: Some(1),
            ..draft.clone()
        }));
        assert!(!allowed(&QueuePlan {
            days: [false; 7],
            ..draft.clone()
        }));
        assert!(!allowed(&QueuePlan {
            start: Some(1500),
            ..draft.clone()
        }));
        assert!(!allowed(&QueuePlan {
            retries: Some(0),
            ..draft
        }));
    }
}

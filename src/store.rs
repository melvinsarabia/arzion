use crate::model::*;
use anyhow::{Context, Result, ensure};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, fs, path::Path};

const JOBS: TableDefinition<&str, &[u8]> = TableDefinition::new("jobs");
const SETTINGS: TableDefinition<&str, &[u8]> = TableDefinition::new("settings");
const AUDIT: TableDefinition<u64, &[u8]> = TableDefinition::new("audit");

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Data {
    pub tasks: Tasks,
    pub policy: Policy,
}
pub struct Store {
    db: Database,
    pub data: Data,
    pub recent: VecDeque<Event>,
    cursor: u64,
}
#[derive(Deserialize)]
struct OldJob {
    id: Id,
    prompt: String,
    provider: Provider,
    host: Option<String>,
    result: Option<String>,
    reason: String,
}
fn migrate(path: &Path) -> Result<Data> {
    let mut data = Data::default();
    if !path.try_exists()? {
        return Ok(data);
    }
    let old: Vec<OldJob> = serde_json::from_slice(&fs::read(path)?)
        .context("Invalid legacy queue. Original file preserved")?;
    for old in old {
        let r = Request {
            id: old.id,
            prompt: old.prompt,
            provider: old.provider,
            ..Request::default()
        };
        let mut t = Task::new(r, now());
        if let Some(host) = old.host {
            t.phase = match old.result.as_deref() {
                Some("Completed" | "Simulated") => Phase::Completed,
                Some("Cancelled") => Phase::Cancelled,
                Some(_) => Phase::Failed,
                None => Phase::Unknown,
            };
            t.attempts.push(Attempt {
                id: Id::new_v4(),
                host,
                offered: now(),
                granted: Some(now()),
                ended: t.phase.terminal().then(now),
                reason: old.reason,
                progress: Progress {
                    phase: t.phase,
                    output: old.result.unwrap_or_default(),
                    ..Progress::default()
                },
                cancel: false,
                pause: false,
                answer: None,
            });
        }
        ensure!(
            data.tasks.insert(old.id, t).is_none(),
            "Duplicate request in legacy queue"
        );
    }
    Ok(data)
}
impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        let old = dir.join("relay.redb");
        let current = dir.join("arzion.redb");
        ensure!(
            !(old.try_exists()? && current.try_exists()?),
            "Two queue files found. Select the authoritative database before startup."
        );
        let db = Database::create(if old.try_exists()? { old } else { current })
            .context("Open database. Only one coordinator may own a data directory")?;
        let write = db.begin_write()?;
        let mut data = Data::default();
        let mut recent = VecDeque::new();
        let mut cursor = 0;
        {
            let mut jobs = write.open_table(JOBS)?;
            let mut settings = write.open_table(SETTINGS)?;
            let audit = write.open_table(AUDIT)?;
            let config = settings
                .get("policy")?
                .map(|v| serde_json::from_slice::<Policy>(v.value()))
                .transpose()?;
            if let Some(policy) = config {
                data.policy = policy;
                for entry in jobs.iter()? {
                    let (_, row) = entry?;
                    let mut t: Task = serde_json::from_slice(row.value())?;
                    if t.phase.reserved() && t.phase != Phase::Offered {
                        t.phase = Phase::Unknown;
                    }
                    data.tasks.insert(t.request.id, t);
                }
                for entry in audit.iter()?.rev().take(500) {
                    let (key, row) = entry?;
                    cursor = cursor.max(key.value());
                    recent.push_front(serde_json::from_slice(row.value())?);
                }
            } else {
                data = migrate(&dir.join("queue.json"))?;
                for (id, t) in &data.tasks {
                    jobs.insert(id.to_string().as_str(), serde_json::to_vec(t)?.as_slice())?;
                }
                settings.insert("policy", serde_json::to_vec(&data.policy)?.as_slice())?;
            }
        }
        write.commit()?;
        Ok(Self {
            db,
            data,
            recent,
            cursor,
        })
    }
    pub fn commit(&mut self, next: Data, mut events: Vec<Event>) -> Result<()> {
        let changes: Vec<_> = next
            .tasks
            .iter()
            .filter(|(id, t)| self.data.tasks.get(*id) != Some(*t))
            .collect();
        let policy_change = self.data.policy != next.policy;
        if events.is_empty() && changes.is_empty() && !policy_change {
            return Ok(());
        }
        let tx = self.db.begin_write()?;
        {
            let mut jobs = tx.open_table(JOBS)?;
            for (id, t) in changes {
                jobs.insert(id.to_string().as_str(), serde_json::to_vec(t)?.as_slice())?;
                if self.data.tasks.get(id).map(|old| old.phase) != Some(t.phase) {
                    events.push(Event {
                        at: now(),
                        actor: t.host().unwrap_or("scheduler").into(),
                        action: t.phase.key().into(),
                        task: Some(*id),
                    });
                }
            }
            if policy_change {
                tx.open_table(SETTINGS)?
                    .insert("policy", serde_json::to_vec(&next.policy)?.as_slice())?;
            }
            let mut audit = tx.open_table(AUDIT)?;
            for (i, event) in events.iter().enumerate() {
                audit.insert(
                    self.cursor + 1 + i as u64,
                    serde_json::to_vec(event)?.as_slice(),
                )?;
            }
        }
        tx.commit()?;
        self.cursor += events.len() as u64;
        self.recent.extend(events);
        while self.recent.len() > 500 {
            self.recent.pop_front();
        }
        self.data = next;
        Ok(())
    }
    pub fn events(&self, after: u64) -> Result<Vec<(u64, Event)>> {
        let tx = self.db.begin_read()?;
        let audit = tx.open_table(AUDIT)?;
        let mut result = vec![];
        for entry in audit.range(after.saturating_add(1)..)?.take(500) {
            let (k, v) = entry?;
            result.push((k.value(), serde_json::from_slice(v.value())?));
        }
        Ok(result)
    }
}

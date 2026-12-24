use crate::{library::Library, policy::notice};
use anyhow::{Result, ensure};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
pub const INCOMPLETE: &str =
    "Some audio could not be removed. Check storage access and restart to retry.";

pub fn annotate(db: &Library, items: &mut [Value]) {
    for item in items {
        if matches!(
            item["state"].as_str(),
            Some("recording" | "archived" | "deleting")
        ) {
            continue;
        }
        let Some(id) = item["id"].as_i64() else {
            continue;
        };
        let Ok(dir) = db.dir(id) else { continue };
        if let Ok(meta) = dir.join("Audio.wav").metadata() {
            item["audioBytes"] = json!(meta.len());
        }
    }
}

pub fn preview(db: &Library, days: u64, now: DateTime<Utc>) -> Result<Vec<Value>> {
    ensure!(matches!(days, 30 | 90 | 180));
    let cutoff = now - Duration::days(days as i64);
    let mut candidates = db.list("")?;
    candidates.retain(|m| {
        let org_state = m["org"]["organizationState"].as_str().unwrap_or("");
        let has_active_move = m["id"]
            .as_i64()
            .and_then(|id| {
                db.db
                    .lock()
                    .ok()
                    .and_then(|c| crate::organization::has_active_movement_journal(&c, id).ok())
            })
            .unwrap_or(false);
        !has_active_move
            && !matches!(org_state, "moving" | "quarantined")
            && m["state"] == "ready"
            && m["text"] == true
            && m["hasSpeech"] == true
            && m["failure"].as_str().unwrap_or("").is_empty()
            && m["started"]
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|t| t <= cutoff)
    });
    annotate(db, &mut candidates);
    candidates.retain(|m| m["audioBytes"].is_number());
    Ok(candidates)
}

fn ids(items: Vec<Value>) -> Vec<i64> {
    items.iter().filter_map(|m| m["id"].as_i64()).collect()
}

// An older review reminder never constitutes authorization to delete files.
pub fn prepare(db: &Library, old: &Value, new: &mut Value, now: DateTime<Utc>) -> Result<Vec<i64>> {
    let confirmation = new.as_object_mut().and_then(|o| o.remove("confirmedIds"));
    if new["autoDelete"] != true
        || (old["autoDelete"] == true && old["retention"] == new["retention"])
    {
        return Ok(vec![]);
    }
    let planned = ids(preview(db, new["retention"].as_u64().unwrap_or(0), now)?);
    ensure!(
        confirmation == Some(json!(planned)),
        notice("Audio files changed. Review the retention preview again.")
    );
    Ok(planned)
}

pub fn remove(db: &Library, batch: Vec<i64>) -> Result<()> {
    let mut failed = false;
    for id in batch {
        // The library rechecks state, ownership, and verified speech inside its deletion transaction.
        if db.delete_auto_retained(id).is_err() {
            failed = true
        }
    }
    ensure!(!failed, notice(INCOMPLETE));
    Ok(())
}

pub fn maintain(db: &Library, cfg: &Value, now: DateTime<Utc>) -> Result<()> {
    if cfg["autoDelete"] == true {
        remove(
            db,
            ids(preview(db, cfg["retention"].as_u64().unwrap_or(0), now)?),
        )?;
    }
    Ok(())
}

use crate::models::model;
use anyhow::{Result, ensure};
use serde_json::Value;

// Only diagnostics explicitly constructed here may cross IPC. Native errors can include paths.
#[derive(Debug)]
struct Notice(String);
impl std::fmt::Display for Notice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Notice {}
pub fn notice(message: &'static str) -> anyhow::Error {
    Notice(message.into()).into()
}
pub fn public_message(error: &anyhow::Error, fallback: &str) -> String {
    error
        .downcast_ref::<Notice>()
        .map(|n| n.0.clone())
        .unwrap_or_else(|| fallback.to_owned())
}
pub fn background_on_close(mode: &str, id: Option<i64>) -> bool {
    id.is_some() && matches!(mode, "starting" | "recording" | "paused" | "saving")
}
pub const BINDINGS: [&str; 5] = [
    "Start or stop",
    "Pause or resume",
    "Restore window",
    "Today’s folder",
    "Latest transcript",
];
pub fn install_keys(
    keys: &[&str],
    mut apply: impl FnMut(Option<(usize, &str)>) -> Result<()>,
) -> Result<()> {
    ensure!(keys.len() <= BINDINGS.len());
    apply(None).map_err(|_| {
        notice("Unable to clear Windows shortcuts. Restart the app and check Settings.")
    })?;
    for (i, key) in keys.iter().enumerate() {
        if key.is_empty() {
            continue;
        }
        if apply(Some((i, key))).is_err() {
            let advice = if apply(None).is_err() {
                "Windows could not release all shortcuts. Restart the app."
            } else {
                "Choose a different key combination in Settings."
            };
            return Err(Notice(format!(
                "Shortcut unavailable for {}. {advice}",
                BINDINGS[i]
            ))
            .into());
        }
    }
    Ok(())
}
pub fn shortcut_rollback(error: &anyhow::Error, restore: Result<()>) -> anyhow::Error {
    let first = public_message(error, "Settings could not be saved.");
    match restore {
        Ok(()) => Notice(format!("{first} Previous shortcuts restored.")).into(),
        Err(e) => Notice(format!(
            "{first} Previous shortcuts could not be restored. {}",
            public_message(&e, "Check Settings.")
        ))
        .into(),
    }
}
pub fn can_start(mode: &str) -> bool {
    mode.is_empty()
}
pub fn validate(p: &Value) -> Result<()> {
    ensure!((1..=8).contains(&p["threads"].as_u64().unwrap_or(0)));
    model(p["model"].as_str().unwrap_or(""))?;
    ensure!(matches!(
        p["language"].as_str(),
        Some(
            "auto"
                | "en"
                | "hi"
                | "te"
                | "ta"
                | "kn"
                | "ml"
                | "mr"
                | "bn"
                | "gu"
                | "fr"
                | "es"
                | "de"
                | "ja"
                | "zh"
                | "pt"
                | "ar"
        )
    ));
    if let Some(keys) = p.get("shortcuts") {
        let keys = keys
            .as_array()
            .ok_or_else(|| notice("Enter valid shortcuts."))?;
        ensure!(keys.len() == 5);
        let mut seen = std::collections::HashSet::new();
        for (i, value) in keys.iter().enumerate() {
            let key = value
                .as_str()
                .ok_or_else(|| notice("Enter valid shortcuts."))?;
            if !key.is_empty()
                && (key.len() >= 60 || !key.contains('+') || !seen.insert(key.to_lowercase()))
            {
                return Err(Notice(format!(
                    "Invalid or duplicate shortcut for {}.",
                    BINDINGS[i]
                ))
                .into());
            }
        }
    }
    Ok(())
}

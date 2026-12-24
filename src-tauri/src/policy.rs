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
pub fn switch_target(args: &Value, devices: &Value) -> Result<(usize, String)> {
    let channel = args["channel"].as_u64().unwrap_or(2) as usize;
    let device = args["device"].as_str().unwrap_or("");
    ensure!(
        args["confirmed"] == true
            && channel < 2
            && !device.is_empty()
            && devices[channel].as_array().is_some_and(|list| {
                list.iter().any(|d| {
                    d["id"] == device && d.get("available").is_none_or(|v| v == true)
                })
            }),
        notice("Device unavailable. Refresh devices and confirm the new source.")
    );
    Ok((channel, device.into()))
}
pub fn validate(p: &Value) -> Result<()> {
    for key in [
        "auto",
        "autoDelete",
        "background",
        "gpu",
        "skipSilence",
        "dedupeEcho",
        "highlightUncertain",
        "vocabularyEnabled",
        "rememberCorrections",
        "startup",
        "organizationEnabled",
        "semanticEnabled",
        "autoFileEnabled",
    ] {
        ensure!(p.get(key).is_none_or(Value::is_boolean));
    }
    if let Some(em) = p.get("embeddingModel") {
        let s = em
            .as_str()
            .ok_or_else(|| notice("Choose a supported embedding model."))?;
        ensure!(
            s.is_empty()
                || s == "lexical-only"
                || crate::embedding_models::find_spec(s).is_ok(),
            notice("Choose a supported embedding model.")
        );
    }
    if let Some(fo) = p.get("folderOrganization") {
        ensure!(
            matches!(fo.as_str(), Some("flat" | "by_project")),
            notice("Choose a supported folder organization mode.")
        );
    }
    if let Some(q) = p.get("quality") {
        ensure!(matches!(q.as_str(), Some("fast" | "balanced" | "high")));
    }
    if let Some(rp) = p.get("recognitionProfile") {
        ensure!(matches!(
            rp.as_str(),
            Some(
                "general_english"
                    | "indian_english"
                    | "auto_detect"
                    | "multilingual"
                    | "explicit_language"
            )
        ));
    }
    if let Some(vp) = p.get("vocabularyProfile") {
        ensure!(
            vp.as_str()
                .is_some_and(crate::profiles::is_valid_vocabulary_profile),
            notice("Choose a supported vocabulary profile.")
        );
    }
    for mode_key in ["adaptiveNoiseReduction", "autoGain"] {
        if let Some(m) = p.get(mode_key) {
            ensure!(matches!(m.as_str(), Some("off" | "auto" | "on")));
        }
    }
    if let Some(corr) = p.get("corrections") {
        crate::profiles::validate_corrections(corr)?;
    }
    if let Some(vocab) = p.get("vocabulary") {
        let list = vocab
            .as_array()
            .ok_or_else(|| notice("Vocabulary must be a list of words or phrases."))?;
        ensure!(
            list.len() <= 200,
            notice("Keep custom vocabulary to 200 entries or fewer.")
        );
        for item in list {
            let word = item
                .as_str()
                .ok_or_else(|| notice("Vocabulary entries must be text."))?;
            ensure!(
                word.len() <= 64 && !word.chars().any(char::is_control),
                notice("Vocabulary entries must be short single-line terms.")
            );
        }
    }
    if p.get("retention").is_some() || p["autoDelete"] == true {
        ensure!(
            matches!(p["retention"].as_u64(), Some(30 | 90 | 180))
                || (p["retention"] == 0 && p["autoDelete"] != true)
        );
    }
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

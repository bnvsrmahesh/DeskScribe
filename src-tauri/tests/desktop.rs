use meeting_assistant::policy::*;
use serde_json::json;
#[test]
fn failure_to_restore_previous_bindings_is_visible() {
    let error = shortcut_rollback(
        &notice("New shortcut failed."),
        Err(notice("Restore window shortcut conflicted.")),
    );
    let message = public_message(&error, "fallback");
    assert!(message.contains("could not be restored"));
    assert!(message.contains("Restore window"));
}
#[test]
fn window_close_backgrounds_only_an_active_meeting() {
    for mode in ["starting", "recording", "paused", "saving"] {
        assert!(background_on_close(mode, Some(7)));
        assert!(!background_on_close(mode, None));
    }
    assert!(!background_on_close("", Some(1)));
    assert!(!background_on_close("testing", None));
}
#[test]
fn failed_shortcut_batch_never_leaves_a_prefix() {
    let mut active = Vec::new();
    let err = install_keys(&["Ctrl+R", "Ctrl+Q", "Ctrl+P"], |key| {
        match key {
            None => active.clear(),
            Some((1, _)) => anyhow::bail!("OS conflict"),
            Some((i, _)) => active.push(i),
        }
        Ok(())
    })
    .unwrap_err();
    assert!(active.is_empty());
    assert!(err.to_string().contains("Pause or resume"));
}
#[test]
fn only_safe_diagnostics_reach_the_window() {
    let fallback = "Unable to start";
    assert_eq!(
        public_message(&anyhow::anyhow!("private folder"), fallback),
        fallback
    );
    let ids = ["one".into(), "two".into()];
    let err =
        meeting_assistant::devices::check_sources(&ids, &["different".into(), "two".into()], false)
            .unwrap_err();
    assert!(public_message(&err, fallback).contains("Device changed"));
}
#[test]
fn duplicate_shortcut_rejection_is_case_insensitive() {
    let mut settings = json!({"model":"medium","threads":4,"language":"auto","shortcuts":["Ctrl+Alt+R","Ctrl+Alt+P","Ctrl+Alt+M","",""]});
    assert!(validate(&settings).is_ok());
    settings["shortcuts"][4] = json!("ctrl+alt+r");
    assert!(validate(&settings).is_err());
}
#[test]
fn validates_preferences_and_actions() {
    assert!(validate(&json!({"threads":0})).is_err());
    assert!(validate(&json!({"threads":4,"language":"en","model":"small"})).is_ok());
    assert!(validate(&json!({"model":"../../model","threads":3})).is_err());
    assert!(
        validate(&json!({"threads":3,"language":"en","shortcuts":["Ctrl+M","Ctrl+M"]})).is_err()
    );
    assert!(validate(&json!({"threads":3,"language":"en","model":"small","quality":"balanced","skipSilence":true,"dedupeEcho":true,"highlightUncertain":true,"vocabularyEnabled":true,"vocabulary":["Snowflake","Power BI"]})).is_ok());
    assert!(validate(&json!({"threads":3,"language":"en","model":"small","quality":"ultra"})).is_err());
    assert!(validate(&json!({"threads":3,"language":"en","model":"small","vocabulary":[123]})).is_err());
    assert!(!can_start("saving"));
    assert!(!can_start("recording"));
    assert!(can_start(""));
}

#[test]
fn device_snapshot_bridge_preserves_missing_endpoints_and_serializes_camel_case() {
    use meeting_assistant::device_monitor::{AudioBackend, DeviceEndpoint, DeviceMonitor};
    use meeting_assistant::devices::inject_missing_endpoints;
    use std::sync::Arc;

    struct FakeBackend;
    impl AudioBackend for FakeBackend {
        fn scan(&self) -> anyhow::Result<(Vec<DeviceEndpoint>, Vec<DeviceEndpoint>)> {
            Ok((
                vec![DeviceEndpoint {
                    id: "mic-1".into(),
                    name: "Built-in Mic".into(),
                    available: true,
                    default: true,
                }],
                vec![DeviceEndpoint {
                    id: "out-1".into(),
                    name: "Speakers".into(),
                    available: true,
                    default: true,
                }],
            ))
        }
        fn subscribe(&self, _signal: Box<dyn Fn(bool) + Send + Sync>) -> anyhow::Result<Box<dyn Send>> {
            Ok(Box::new(()))
        }
    }

    let monitor = DeviceMonitor::start(Arc::new(FakeBackend), Arc::new(|_| {}));
    let snap = monitor.snapshot();
    let payload = serde_json::to_value(inject_missing_endpoints(
        &snap,
        ["mic-pinned-missing", ""],
        ["", "out-active-missing"],
    ))
    .unwrap();
    assert_eq!(payload["revision"], 1);
    assert_eq!(payload["stale"], false);
    assert_eq!(payload["inputs"].as_array().unwrap().len(), 2);
    assert_eq!(payload["inputs"][1]["id"], "mic-pinned-missing");
    assert_eq!(payload["inputs"][1]["available"], false);
    assert_eq!(payload["outputs"].as_array().unwrap().len(), 2);
    assert_eq!(payload["outputs"][1]["id"], "out-active-missing");
    assert_eq!(payload["outputs"][1]["available"], false);
    monitor.shutdown();
}

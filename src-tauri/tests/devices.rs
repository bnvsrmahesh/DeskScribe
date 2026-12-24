use meeting_assistant::{
    device_monitor::{DeviceEndpoint, DeviceSnapshot},
    devices::{check_resolved_sources, check_sources, inject_missing_endpoints, resolve, resolve_detailed},
    policy::switch_target,
};
use serde_json::json;

#[test]
fn cannot_capture_without_visible_sources() {
    let ids = ["mic".to_string(), "pc".to_string()];
    assert!(check_sources(&ids, &ids, false).is_ok());
    assert!(check_sources(&ids, &["other".into(), "pc".into()], true).is_err());
    let one = ["".into(), "pc".into()];
    assert!(check_sources(&one, &one, false).is_err());
    assert!(check_sources(&one, &one, true).is_ok());
    assert!(check_sources(&["".into(), "".into()], &["".into(), "".into()], true).is_err())
}

#[test]
fn pinned_missing_device_cannot_silent_fallback_to_default_and_active_switch_requires_available() {
    let dev_json = json!([
        [
            {"id": "mic-default", "name": "Built-in Mic", "default": true, "available": true},
            {"id": "mic-off", "name": "Unplugged Mic", "default": false, "available": false}
        ],
        [
            {"id": "spk-default", "name": "Speakers", "default": true, "available": true},
            {"id": "spk-legacy", "name": "Legacy Speakers", "default": false}
        ]
    ]);
    // Missing or unavailable pinned ID must never fall back to default.
    assert_eq!(
        resolve(&dev_json, &json!({"mic": "mic-missing", "output": ""})),
        ["".to_string(), "spk-default".to_string()]
    );
    assert_eq!(
        resolve(&dev_json, &json!({"mic": "mic-off", "output": ""})),
        ["".to_string(), "spk-default".to_string()]
    );

    let pair = [
        vec![
            DeviceEndpoint {
                id: "mic-default".into(),
                name: "Built-in Mic".into(),
                available: true,
                default: true,
            },
            DeviceEndpoint {
                id: "mic-off".into(),
                name: "Unplugged Mic".into(),
                available: false,
                default: false,
            },
        ],
        vec![DeviceEndpoint {
            id: "spk-default".into(),
            name: "Speakers".into(),
            available: true,
            default: true,
        }],
    ];
    let resolved = resolve_detailed(&pair, &json!({"mic": "mic-missing", "output": ""}));
    assert_eq!(resolved[0].saved_id, "mic-missing");
    assert_eq!(resolved[0].effective_id, "");
    assert!(!resolved[0].available);
    assert!(!resolved[0].is_default);
    assert!(check_resolved_sources(&resolved, &resolved, true).is_err());

    let snapshot = DeviceSnapshot {
        revision: 1,
        inputs: pair[0].clone(),
        outputs: pair[1].clone(),
        stale: false,
    };
    let pinned = inject_missing_endpoints(&snapshot, ["mic-missing", ""], ["", "spk-default"]);
    assert!(
        pinned
            .inputs
            .iter()
            .any(|d| d.id == "mic-missing" && !d.available && !d.default)
    );

    assert_eq!(
        switch_target(
            &json!({"channel": 0, "device": "mic-default", "confirmed": true}),
            &dev_json
        )
        .unwrap(),
        (0, "mic-default".into())
    );
    assert_eq!(
        switch_target(
            &json!({"channel": 1, "device": "spk-legacy", "confirmed": true}),
            &dev_json
        )
        .unwrap(),
        (1, "spk-legacy".into())
    );
    assert!(
        switch_target(
            &json!({"channel": 0, "device": "mic-off", "confirmed": true}),
            &dev_json
        )
        .is_err()
    );
    assert!(
        switch_target(
            &json!({"channel": 0, "device": "mic-missing", "confirmed": true}),
            &dev_json
        )
        .is_err()
    );
}

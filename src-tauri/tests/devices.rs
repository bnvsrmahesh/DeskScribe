use meeting_assistant::devices::check_sources;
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

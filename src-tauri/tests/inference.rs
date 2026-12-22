use meeting_assistant::{jobs::*, models::*};
#[test]
fn reject_untrusted_download() {
    assert!(model("../bad").is_err());
    assert!(model("small").is_ok());
    assert_eq!(model("base").unwrap().size, 147951465);
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("file");
    std::fs::write(&p, b"bad").unwrap();
    assert!(!verify(&p, &model("small").unwrap()).unwrap());
}
#[test]
fn segment_merge_keeps_overlapping_speech() {
    let mut a = vec![
        segment(1, 350, 400, "Hello"),
        segment(0, 350, 500, "Hello"),
        segment(0, 550, 800, "Another"),
    ];
    merge(&mut a);
    assert_eq!(a.len(), 3);
    assert_eq!(a[0]["speaker"], "Me");
    assert_eq!(a[1]["speaker"], "Remote Participants");
    assert_eq!(a[0]["possibleEcho"], true);
    assert_eq!(a[2]["ms"], 550);
}
#[test]
fn silence_and_split() {
    assert!(silent(&[0.; 16000]));
    assert!(!silent(&[0.2; 16000]));
    let (mic, pc) = channels(&[0, 64, 0, 0, 0, 0, 0, 192]);
    assert_eq!(mic, [0.5, 0.]);
    assert_eq!(pc, [0., -0.5]);
}

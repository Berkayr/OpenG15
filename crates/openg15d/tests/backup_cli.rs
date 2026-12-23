#![cfg(target_os = "linux")]

mod common;

use common::{FakeService, temp_dir};
use openg15_core::ipc::{Configuration, Request};

#[test]
fn settings_move_between_two_services() {
    let dir = temp_dir("backup-cli");
    let mut data = Configuration::default();
    for line in [
        "mode-save name=Quiet%20work icon=🌙 points=40:0,60:10",
        "rule-add app=editor mode=5",
        "rule-move app=editor direction=up",
        "battery-rule off",
        "set mode=5 steady=1 predict=0 auto=1",
    ] {
        data.execute(Request::parse(line).unwrap()).unwrap();
    }
    let source = FakeService::start(&dir, "source", data.clone());
    let target = FakeService::start(&dir, "target", Configuration::default());
    let file = dir.join("settings.txt");
    let path = file.to_str().unwrap();

    let result = source.run(&["export", path]);
    assert!(result.status.success(), "{result:?}");
    let text = std::fs::read(&file).unwrap();
    assert_eq!(source.run(&["export"]).stdout, text);
    // An existing file is never overwritten.
    assert!(!source.run(&["export", path]).status.success());
    assert_eq!(std::fs::read(&file).unwrap(), text);

    let result = target.run(&["import", path]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(target.data(), data);
    let again = target.run(&["import", path]);
    assert_eq!(again.stdout, b"Settings already match the file.\n");

    let before = target.data();
    let bad = dir.join("bad.txt");
    let text = String::from_utf8(text).unwrap();
    std::fs::write(&bad, format!("{text}../etc = gaming\n")).unwrap();
    let large = dir.join("large.txt");
    std::fs::write(&large, text + &"# filler\n".repeat(8000)).unwrap();
    for args in [
        &["import", bad.to_str().unwrap()][..],
        &["import", large.to_str().unwrap()],
        &["import", dir.join("missing").to_str().unwrap()],
        &["import"],
    ] {
        let result = target.run(args);
        assert!(!result.status.success(), "{args:?}");
        assert!(!result.stderr.is_empty());
    }
    assert_eq!(target.data(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

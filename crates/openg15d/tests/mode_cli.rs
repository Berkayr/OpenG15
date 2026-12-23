#![cfg(target_os = "linux")]

mod common;

use common::{FakeService, temp_dir};
use openg15_core::ipc::{Configuration, Request};

#[test]
fn mode_and_smart_commands_change_the_saved_choice() {
    let dir = temp_dir("mode-cli");
    let mut data = Configuration::default();
    let save = "mode-save name=Quiet%20work icon= points=40:0,60:10";
    data.execute(Request::parse(save).unwrap()).unwrap();
    let service = FakeService::start(&dir, "sock", data);
    let run = |args: &[&str]| {
        let result = service.run(args);
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    for (name, id, shown) in [
        ("gaming", 2, "Mode: Gaming (2)\n"),
        ("Silent", 0, "Mode: Silent (0)\n"),
        ("quiet", 0, "Mode: Silent (0)\n"),
        ("3", 3, "Mode: Render / 3D (3)\n"),
        ("quiet WORK", 5, "Mode: Quiet work (5)\n"),
    ] {
        assert!(run(&["mode", name]).starts_with(shown), "{name}");
        assert_eq!(service.data().settings.mode, id, "{name}");
    }
    assert!(run(&["mode", "battery"]).contains("Smart is on"));
    assert_eq!(run(&["smart", "toggle"]), "Smart: off\n");
    assert!(!service.data().settings.auto);
    assert_eq!(run(&["mode", "battery"]), "Mode: Battery (4)\n");
    assert_eq!(run(&["smart", "toggle"]), "Smart: on\n");
    assert_eq!(run(&["smart", "off"]), "Smart: off\n");
    assert_eq!(run(&["smart", "on"]), "Smart: on\n");
    let before = service.data();
    for args in [
        &["mode", "turbo"][..],
        &["mode", "6"],
        &["mode"],
        &["smart", "maybe"],
        &["smart"],
    ] {
        let result = service.run(args);
        assert!(!result.status.success(), "{args:?}");
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
    assert_eq!(service.data(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

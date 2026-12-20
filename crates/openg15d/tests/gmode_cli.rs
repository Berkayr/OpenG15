#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::Command;

#[test]
fn gmode_cli_toggles_and_reports_errors() {
    let socket =
        std::env::temp_dir().join(format!("openg15-gmode-cli-{}.sock", std::process::id()));
    let listener = UnixListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        for (request, reply) in [
            ("info", "ok info gmode=0"),
            ("gmode on", "ok mode=1 active=2 why=gmode"),
            ("info", "ok info gmode=1"),
            ("gmode off", "ok mode=1 active=1 why=-"),
            ("info", "err hardware unsupported"),
            ("info", "ok info gmode=-"),
            ("info", "ok info gmode=0"),
            ("gmode on", "err feature unavailable"),
        ] {
            let (mut client, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&client).read_line(&mut line).unwrap();
            assert_eq!(line.trim(), request);
            writeln!(client, "{reply}").unwrap();
        }
    });
    let toggle = || {
        Command::new(env!("CARGO_BIN_EXE_openg15d"))
            .args(["gmode", "toggle", "--socket"])
            .arg(&socket)
            .output()
            .unwrap()
    };
    for expected in ["G-Mode on\n", "G-Mode off\n"] {
        let result = toggle();
        assert!(result.status.success());
        assert_eq!(result.stdout, expected.as_bytes());
        assert!(result.stderr.is_empty());
    }
    for error in [
        "hardware unsupported",
        "G-Mode state unavailable",
        "feature unavailable",
    ] {
        let result = toggle();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains(error));
    }
    server.join().unwrap();
    std::fs::remove_file(&socket).unwrap();
    let result = toggle();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("service is not running or reachable")
    );
}

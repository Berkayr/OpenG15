#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::Command;

#[test]
fn history_csv_exports_buckets_and_reports_service_errors() {
    let socket =
        std::env::temp_dir().join(format!("openg15-history-csv-{}.sock", std::process::id()));
    let listener = UnixListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        for (range, reply) in [
            (
                "24h",
                "ok history range=24h end=100000 cooling=- power=- rpm=- points=0,20,30,50,40,45,60,0,123,2000|2,30,40,75,-,-,-,100,-,-",
            ),
            (
                "24h",
                "ok history range=24h end=100000 cooling=- power=- rpm=- points=",
            ),
            (
                "7d",
                "ok history range=7d end=700000 cooling=- power=- rpm=- points=1,20,30,40,-,-,-,0,0,0",
            ),
            (
                "30d",
                "ok history range=30d end=3000000 cooling=- power=- rpm=- points=239,-,-,-,40,50,60,0,-,-",
            ),
            (
                "24h",
                "ok history range=7d end=100000 cooling=- power=- rpm=- points=",
            ),
            ("24h", "err history unavailable"),
            (
                "24h",
                "ok history range=24h end=100000 cooling=- power=- rpm=- points=",
            ),
        ] {
            let (mut client, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&client).read_line(&mut line).unwrap();
            assert_eq!(line.trim(), format!("history range={range}"));
            writeln!(client, "{reply}").unwrap();
        }
    });
    let history = |range: &str, csv: bool| {
        Command::new(env!("CARGO_BIN_EXE_openg15d"))
            .args(["history", range, "--socket"])
            .arg(&socket)
            .args(csv.then_some("--csv"))
            .output()
            .unwrap()
    };
    let header = "bucket_start_unix_s,bucket_duration_s,cpu_min_c,cpu_avg_c,cpu_max_c,gpu_min_c,gpu_avg_c,gpu_max_c,gpu_asleep_percent,cpu_w,fan_rpm\n";
    let result = history("24h", true);
    assert!(result.status.success());
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        format!("{header}13600,360,20,30,50,40,45,60,0,12.3,2000\n14320,360,30,40,75,,,,100,,\n")
    );
    let result = history("24h", true);
    assert!(result.status.success());
    assert_eq!(result.stdout, header.as_bytes());
    for (range, row) in [
        ("7d", "97720,2520,20,30,40,,,,0,0.0,0\n"),
        ("30d", "2989200,10800,,,,40,50,60,0,,\n"),
    ] {
        let result = history(range, true);
        assert!(result.status.success());
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("{header}{row}")
        );
    }
    for _ in 0..2 {
        let result = history("24h", true);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
    let result = history("24h", false);
    assert!(result.status.success());
    assert!(
        String::from_utf8(result.stdout)
            .unwrap()
            .starts_with("History 24h (bucket start, local time; 6 min per bucket)\n")
    );
    server.join().unwrap();
    std::fs::remove_file(&socket).unwrap();
    let result = history("24h", true);
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
}

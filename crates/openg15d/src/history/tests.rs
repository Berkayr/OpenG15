use super::*;

fn record(sequence: u32, time: u64) -> Record {
    Record {
        sequence,
        time,
        cpu: 65,
        gpu: ASLEEP,
        watts10: 400,
        rpm: 3000,
        mode: 1,
        ac: 1,
    }
}

#[test]
fn ring_wrap_restart_and_torn_record() {
    let path = std::env::temp_dir().join(format!("openg15-history-ring-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    {
        let mut ring = Ring::open_with_capacity(&path, 3).unwrap();
        for n in 0..5 {
            ring.append(record(0, n * 60)).unwrap();
        }
        assert_eq!(ring.file.metadata().unwrap().len(), (3 * SIZE) as u64);
    }
    {
        let mut ring = Ring::open_with_capacity(&path, 3).unwrap();
        assert_eq!(ring.sequence, 5);
        let records = read_records(&mut ring.file, 3).unwrap();
        assert_eq!(
            records.iter().map(|r| r.sequence).collect::<Vec<_>>(),
            [2, 3, 4]
        );
        // A torn overwrite leaves part of the old slot in place.
        ring.file.seek(SeekFrom::Start((2 * SIZE) as u64)).unwrap();
        ring.file.write_all(&record(5, 300).encode()[..12]).unwrap();
    }
    {
        let mut ring = Ring::open_with_capacity(&path, 3).unwrap();
        assert_eq!(ring.sequence, 5);
        assert_eq!(read_records(&mut ring.file, 3).unwrap().len(), 2);
        ring.append(record(0, 360)).unwrap();
        assert_eq!(
            read_records(&mut ring.file, 3)
                .unwrap()
                .last()
                .unwrap()
                .time,
            360
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn partial_tail_and_backward_clock_jump() {
    let records = vec![
        record(0, 1000),
        record(1, 960),
        record(2, 600),
        record(3, 1100),
    ];
    let ordered = chronological(records, 1200);
    assert_eq!(
        ordered.iter().map(|r| r.sequence).collect::<Vec<_>>(),
        [0, 1, 3]
    );
    let path = std::env::temp_dir().join(format!("openg15-history-tail-{}", std::process::id()));
    let mut ring = Ring::open_with_capacity(&path, 3).unwrap();
    ring.append(record(0, 100)).unwrap();
    ring.file.write_all(&record(1, 160).encode()[..14]).unwrap();
    drop(ring);
    let ring = Ring::open_with_capacity(&path, 3).unwrap();
    assert_eq!(ring.sequence, 1);
    drop(ring);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn buckets_keep_missing_values_and_gaps() {
    let end = 100_000;
    let start = end - HistoryRange::Day.seconds();
    let mut a = record(0, start);
    a.gpu = 50;
    let mut b = record(1, start + 60);
    b.cpu = 75;
    b.watts10 = MISSING;
    let mut c = record(2, start + 800);
    c.watts10 = 600;
    c.rpm = 6000;
    let reply = summarize(&[a, b, c], end, HistoryRange::Day);
    assert_eq!(reply.points.len(), 2);
    assert_eq!(
        reply.points[0],
        HistoryPoint {
            index: 0,
            cpu: Some([65, 70, 75]),
            gpu: Some([50; 3]),
            asleep_percent: 50,
            watts10: Some(400),
            rpm: Some(3000),
        }
    );
    assert_eq!(reply.points[1].index, 2);
    assert_eq!(reply.points[1].gpu, None);
    assert_eq!(reply.points[1].asleep_percent, 100);
    assert_eq!(reply.cooling, None);
    assert_eq!(reply.watts10, Some(500));
    assert_eq!(reply.rpm, Some(4000));
}

fn thermal_window(start: u64, mode: u8, loaded: u8, power: u16, count: u32) -> Vec<Record> {
    (0..15 + count)
        .map(|i| Record {
            sequence: i,
            time: start + u64::from(i) * 60,
            mode,
            cpu: if i < 15 { 40 } else { loaded },
            watts10: if i < 15 { 100 } else { power },
            ..record(i, start)
        })
        .collect()
}

#[test]
fn cooling_needs_comparable_sustained_samples() {
    let start = 1_000_000;
    let recent = start + 15 * 86_400;
    let end = recent + 86_400;
    let base = thermal_window(start, 1, 70, 350, 62);
    let compare = |other: Vec<Record>| {
        let mut all = base.clone();
        all.extend(other);
        trend::cooling(&all, end)
    };
    assert_eq!(compare(thermal_window(recent, 1, 76, 350, 62)), Some(6));
    assert_eq!(compare(thermal_window(recent, 1, 74, 350, 62)), Some(0));
    // Same °C per W above idle, despite higher load temperature.
    assert_eq!(compare(thermal_window(recent, 1, 112, 700, 62)), Some(0));
    assert_eq!(compare(thermal_window(recent, 1, 80, 350, 61)), None);
    assert_eq!(compare(thermal_window(recent, 2, 80, 350, 62)), None);
    let mut interrupted = thermal_window(recent, 1, 80, 350, 100);
    for r in interrupted.iter_mut().skip(15).step_by(3) {
        r.ac = 0;
    }
    assert_eq!(compare(interrupted), None);
    assert_eq!(trend::cooling(&base, start + 86_400), None);
}

#[cfg(unix)]
#[test]
fn history_rejects_symlink_and_hard_link() {
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(format!("openg15-history-links-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let victim = root.join("victim");
    let path = root.join("history");
    fs::write(&victim, b"untouched").unwrap();
    symlink(&victim, &path).unwrap();
    assert!(Ring::open(&path).is_err());
    assert!(reply(&path, HistoryRange::Day).is_err());
    fs::remove_file(&path).unwrap();
    fs::hard_link(&victim, &path).unwrap();
    assert!(Ring::open(&path).is_err());
    assert!(reply(&path, HistoryRange::Day).is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"untouched");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn exhausted_sequence_is_rejected_without_overflow() {
    let path =
        std::env::temp_dir().join(format!("openg15-history-overflow-{}", std::process::id()));
    let mut ring = Ring::open_with_capacity(&path, 1).unwrap();
    ring.sequence = u32::MAX;
    assert!(ring.append(record(0, 0)).is_err());
    drop(ring);
    std::fs::write(&path, record(u32::MAX, 1).encode()).unwrap();
    assert!(Ring::open_with_capacity(&path, 1).is_err());
    std::fs::remove_file(path).unwrap();
}

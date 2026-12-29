use crate::{AppWindow, GpuAppInfo, State, ask_line};
use openg15_core::ipc::{
    GpuApps, HistoryPoint, HistoryRange, HistoryReply, Request,
    history::{BUCKETS, local_time},
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::fmt::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const REFRESH: Duration = Duration::from_secs(60);
const WIDTH: f32 = 960.0;
const HEIGHT: f32 = 150.0;

#[derive(Default)]
pub struct Poll {
    last: Option<(HistoryRange, Instant)>,
    apps: Option<Instant>,
}

impl State {
    pub fn refresh_history(&mut self, ui: &AppWindow) {
        if ui.get_page() != 4 || !ui.window().is_visible() || !ui.get_service_ok() {
            self.history.last = None;
            return;
        }
        let range = HistoryRange::ALL[ui.get_history_range().clamp(0, 2) as usize];
        let now = Instant::now();
        if self
            .history
            .last
            .is_some_and(|(previous, time)| previous == range && now.duration_since(time) < REFRESH)
        {
            return;
        }
        self.history.last = Some((range, now));
        let reply = if self.demo {
            Ok(demo(range))
        } else {
            ask_line(&self.socket, Request::History(range))
                .and_then(|line| HistoryReply::parse(&line))
        };
        match reply {
            Ok(reply) if reply.range == range => show(ui, &reply),
            _ => {
                show(
                    ui,
                    &HistoryReply {
                        range,
                        ..Default::default()
                    },
                );
                ui.set_history_status(0);
            }
        }
    }
}

impl State {
    pub fn refresh_gpu_apps(&mut self, ui: &AppWindow) {
        if ui.get_page() != 4 || !ui.window().is_visible() || !ui.get_service_ok() {
            self.history.apps = None;
            return;
        }
        let now = Instant::now();
        if self
            .history
            .apps
            .is_some_and(|time| now.duration_since(time) < REFRESH)
        {
            return;
        }
        self.history.apps = Some(now);
        // Empty for a service without this request, which hides the card.
        let apps = if self.demo {
            demo_gpu_apps()
        } else {
            ask_line(&self.socket, Request::GpuApps)
                .and_then(|line| GpuApps::parse(&line))
                .unwrap_or_default()
        };
        let apps = apps.0.into_iter().map(|(app, minutes)| GpuAppInfo {
            app: app.into(),
            minutes: minutes.into(),
        });
        ui.set_gpu_app_minutes(ModelRc::new(VecModel::from_iter(apps)));
    }
}

pub fn demo_gpu_apps() -> GpuApps {
    GpuApps(vec![
        ("blender".into(), 200),
        ("gamescope".into(), 95),
        ("firefox".into(), 12),
    ])
}

fn paths(
    points: &[HistoryPoint],
    temperature: impl Fn(&HistoryPoint) -> Option<[u16; 3]>,
) -> (String, String) {
    let (mut band, mut line) = (String::new(), String::new());
    let step = WIDTH / BUCKETS as f32;
    let y = |t: u16| HEIGHT * (1.0 - f32::from(t) / 125.0);
    let mut previous = None;
    for p in points {
        let Some([min, avg, max]) = temperature(p) else {
            previous = None;
            continue;
        };
        let left = f32::from(p.index) * step;
        let right = left + step;
        let (top, bottom, middle) = (y(max), y(min), y(avg));
        write!(band, "M {left} {top} H {right} V {bottom} H {left} Z ").unwrap();
        let center = left + step / 2.0;
        if !previous.is_some_and(|i| i + 1 == p.index) {
            write!(line, "M {left} {middle} ").unwrap();
        }
        write!(line, "L {center} {middle} ").unwrap();
        previous = Some(p.index);
    }
    (band, line)
}

fn show(ui: &AppWindow, reply: &HistoryReply) {
    let (cpu_band, cpu_line) = paths(&reply.points, |p| p.cpu);
    let (gpu_band, gpu_line) = paths(&reply.points, |p| p.gpu);
    ui.set_history_cpu_band(cpu_band.into());
    ui.set_history_cpu_line(cpu_line.into());
    ui.set_history_gpu_band(gpu_band.into());
    ui.set_history_gpu_line(gpu_line.into());
    ui.set_history_status(if reply.points.is_empty() { 1 } else { 2 });
    ui.set_history_bucket_minutes((reply.range.bucket_seconds() / 60) as i32);
    let peak = |temperature: fn(&HistoryPoint) -> Option<[u16; 3]>| {
        let point = reply
            .points
            .iter()
            .filter_map(|p| temperature(p).map(|band| (p.index, band[2])))
            .max_by_key(|(_, max)| *max);
        point.map_or("–".into(), |(index, value)| {
            let mut label = format!("{value} °C");
            let time = reply
                .end
                .checked_sub(reply.range.seconds())
                .and_then(|start| {
                    start.checked_add(u64::from(index) * reply.range.bucket_seconds())
                })
                .and_then(local_time);
            if let Some(time) = time {
                write!(label, " ({time})").unwrap();
            }
            label.into()
        })
    };
    ui.set_history_cpu_peak(peak(|p| p.cpu));
    ui.set_history_gpu_peak(peak(|p| p.gpu));
    ui.set_history_power(reply.watts10.map_or("–".into(), |w| {
        format!("{:.1}", f32::from(w) / 10.0).into()
    }));
    ui.set_history_rpm(reply.rpm.map_or("–".into(), |rpm| rpm.to_string().into()));
    ui.set_history_cooling(reply.cooling.map_or(-1, i32::from));
}

pub fn demo(range: HistoryRange) -> HistoryReply {
    let points = (0..BUCKETS as u16)
        .filter(|i| !matches!(i, 35..=49 | 115..=139 | 190..=204))
        .map(|index| {
            let frequency = match range {
                HistoryRange::Day => 0.19,
                HistoryRange::Week => 0.12,
                HistoryRange::Month => 0.08,
            };
            let spread = if range == HistoryRange::Day { 5 } else { 10 };
            let variation = ((f32::from(index) * frequency).sin() * 12.0
                + (f32::from(index) * 0.7).sin() * 5.0) as i32;
            let cpu = (62 + variation) as u16;
            let gpu = (53 + variation / 2) as u16;
            let asleep = index % 70 < 24;
            HistoryPoint {
                index,
                cpu: Some([cpu - spread, cpu, cpu + spread + 3]),
                gpu: (!asleep).then_some([gpu - spread / 2, gpu, gpu + spread / 2 + 2]),
                asleep_percent: if asleep { 100 } else { 0 },
                watts10: Some(380 + index % 40),
                rpm: Some(2900 + index % 100),
            }
        })
        .collect();
    HistoryReply {
        range,
        end: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        cooling: Some(7),
        watts10: Some(400),
        rpm: Some(2950),
        points,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_peaks_use_recorded_maxima_and_clear_missing_readings() {
        let (ui, _, _) = crate::tests::demo_window();
        let mut reply = HistoryReply {
            end: 1_797_769_800,
            points: vec![
                HistoryPoint {
                    cpu: Some([30, 50, 92]),
                    gpu: Some([30, 40, 65]),
                    ..Default::default()
                },
                HistoryPoint {
                    index: 2,
                    cpu: Some([45, 65, 80]),
                    asleep_percent: 100,
                    ..Default::default()
                },
                HistoryPoint {
                    index: 7,
                    gpu: Some([35, 55, 75]),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        show(&ui, &reply);
        let start = reply.end - reply.range.seconds();
        let time = local_time(start).unwrap();
        assert_eq!(
            ui.get_history_cpu_peak().as_str(),
            format!("92 °C ({time})")
        );
        let time = local_time(start + 7 * reply.range.bucket_seconds()).unwrap();
        assert_eq!(
            ui.get_history_gpu_peak().as_str(),
            format!("75 °C ({time})")
        );
        assert_eq!(ui.get_history_bucket_minutes(), 6);

        reply.points.remove(0);
        reply.points.pop();
        show(&ui, &reply);
        let time = local_time(start + 2 * reply.range.bucket_seconds()).unwrap();
        assert_eq!(
            ui.get_history_cpu_peak().as_str(),
            format!("80 °C ({time})")
        );
        assert_eq!(ui.get_history_gpu_peak(), "–");

        reply.points.push(HistoryPoint {
            index: 239,
            cpu: Some([30, 50, 80]),
            ..Default::default()
        });
        for range in HistoryRange::ALL {
            reply.range = range;
            show(&ui, &reply);
            let time = local_time(reply.end - range.bucket_seconds()).unwrap();
            assert_eq!(
                ui.get_history_cpu_peak().as_str(),
                format!("80 °C ({time})")
            );
            assert_eq!(
                ui.get_history_bucket_minutes(),
                (range.bucket_seconds() / 60) as i32
            );
        }
        reply.end = u64::MAX;
        show(&ui, &reply);
        assert_eq!(ui.get_history_cpu_peak(), "80 °C");

        show(&ui, &HistoryReply::default());
        assert_eq!(ui.get_history_cpu_peak(), "–");
        assert_eq!(ui.get_history_gpu_peak(), "–");
    }
    #[cfg(not(windows))]
    #[test]
    fn polls_only_visible_health_and_refreshes_on_range_or_minute() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        let (ui, state, _) = crate::tests::demo_window();
        let dir = std::env::temp_dir().join(format!("openg15-history-ui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("history.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            for range in [
                HistoryRange::Day,
                HistoryRange::Month,
                HistoryRange::Month,
                HistoryRange::Month,
            ] {
                let (mut client, _) = listener.accept().unwrap();
                let mut req = String::new();
                BufReader::new(&client).read_line(&mut req).unwrap();
                assert_eq!(req, format!("history range={range}\n"));
                writeln!(client, "{}", demo(range).reply()).unwrap();
            }
        });
        {
            let mut st = state.borrow_mut();
            st.demo = false;
            st.socket = socket;
            ui.set_page(0);
            st.refresh_history(&ui);
            assert!(st.history.last.is_none());
            ui.set_page(4);
            st.refresh_history(&ui);
            assert_eq!(ui.get_history_cooling(), 7);
            st.refresh_history(&ui);
            assert_eq!(st.history.last.unwrap().0, HistoryRange::Day);
        }
        // The selector triggers the IPC request immediately.
        ui.invoke_history_range_changed(2);
        {
            let mut st = state.borrow_mut();
            st.refresh_history(&ui);
            st.history.last = Some((HistoryRange::Month, Instant::now() - REFRESH));
            st.refresh_history(&ui);
            ui.hide().unwrap();
            st.refresh_history(&ui);
            assert!(st.history.last.is_none());
            ui.show().unwrap();
            st.refresh_history(&ui);
        }
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn gpu_apps_are_read_once_a_minute_and_hidden_for_an_older_service() {
        use slint::Model;
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        let (ui, state, _) = crate::tests::demo_window();
        let dir = std::env::temp_dir().join(format!("openg15-gpu-apps-ui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("service.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            for reply in [
                demo_gpu_apps().reply(),
                "err invalid request".into(),
                "ok gpu-apps".into(),
            ] {
                let (mut client, _) = listener.accept().unwrap();
                let mut req = String::new();
                BufReader::new(&client).read_line(&mut req).unwrap();
                assert_eq!(req, "gpu-apps\n");
                writeln!(client, "{reply}").unwrap();
            }
        });
        let mut st = state.borrow_mut();
        st.demo = false;
        st.socket = socket;
        ui.set_page(0);
        st.refresh_gpu_apps(&ui);
        ui.set_page(4);
        st.refresh_gpu_apps(&ui);
        st.refresh_gpu_apps(&ui);
        let first = ui.get_gpu_app_minutes().row_data(0).unwrap();
        assert_eq!((first.app.as_str(), first.minutes), ("blender", 200));
        for _ in 0..2 {
            st.history.apps = Some(Instant::now() - REFRESH);
            st.refresh_gpu_apps(&ui);
            assert_eq!(ui.get_gpu_app_minutes().row_count(), 0);
        }
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paths_break_at_missing_buckets_and_sleep() {
        let points = [
            HistoryPoint {
                index: 0,
                cpu: Some([20, 30, 40]),
                ..Default::default()
            },
            HistoryPoint {
                index: 1,
                ..Default::default()
            },
            HistoryPoint {
                index: 2,
                cpu: Some([20, 30, 40]),
                ..Default::default()
            },
            HistoryPoint {
                index: 4,
                cpu: Some([20, 30, 40]),
                ..Default::default()
            },
        ];
        let (band, line) = paths(&points, |p| p.cpu);
        assert_eq!(line.matches('M').count(), 3);
        assert_eq!(band.matches('Z').count(), 3);
        assert_eq!(paths(&points, |p| p.gpu), (String::new(), String::new()));
    }
}

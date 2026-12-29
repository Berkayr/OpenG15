//! Exercise the actual accessible controls against a local, hardware-free service.
use super::*;
use i_slint_backend_testing::{AccessibleRole as Role, ElementHandle, ElementRoot};
use slint::Model;
mod service;
use service::Connection;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Home,
    Fans,
    NewMode,
    EditMode,
    Auto,
    Manual,
    Rule,
    Performance,
    GMode,
    Health,
    Keyboard,
    FnLock,
    WindowsAuto,
    WindowsPerformance,
    WindowsGMode,
    WindowsHealth,
    WindowsKeyboard,
    WindowsFnLock,
    Settings,
    WindowsSettings,
}

impl View {
    fn windows(self) -> bool {
        matches!(
            self,
            Self::WindowsAuto
                | Self::WindowsPerformance
                | Self::WindowsGMode
                | Self::WindowsHealth
                | Self::WindowsKeyboard
                | Self::WindowsFnLock
                | Self::WindowsSettings
        )
    }

    fn page(self) -> i32 {
        match self {
            Self::Home => 0,
            Self::Fans | Self::NewMode | Self::EditMode => 1,
            Self::Performance | Self::GMode | Self::WindowsPerformance | Self::WindowsGMode => 2,
            Self::Auto | Self::Manual | Self::Rule | Self::WindowsAuto => 3,
            Self::Health | Self::WindowsHealth => 4,
            Self::Keyboard | Self::FnLock | Self::WindowsKeyboard | Self::WindowsFnLock => 5,
            Self::Settings | Self::WindowsSettings => 6,
        }
    }
}

struct Fixture {
    ui: AppWindow,
    state: Rc<RefCell<State>>,
    urls: Rc<RefCell<Vec<String>>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.ui.hide().unwrap();
    }
}

impl Fixture {
    fn new(connection: &Connection, view: View) -> Self {
        connection.reset(
            view != View::Manual,
            matches!(view, View::GMode | View::WindowsGMode),
            matches!(view, View::FnLock | View::WindowsFnLock),
            view != View::Manual,
            view.windows(),
        );
        let ui = AppWindow::new().unwrap();
        ui.set_windows_platform(view.windows());
        // Fit every page control in the viewport. Dropdowns are scrolled separately.
        ui.window().set_size(slint::PhysicalSize::new(2200, 1500));
        let state = Rc::new(RefCell::new(State {
            demo: true,
            demo_gmode: false,
            diagnostics: Default::default(),
            socket: connection.path.clone(),
            #[cfg(not(windows))]
            backend: None,
            #[cfg(not(windows))]
            rapl: None,
            history: Default::default(),
            cpu: VecDeque::new(),
            gpu: VecDeque::new(),
            t0: Instant::now(),
            prefs: Preferences::default(),
            display: Default::default(),
            config: None,
            language_override: Some(1),
            data: Configuration::default(),
            editor: None,
            selected_point: 0,
            last_charge: None,
            tray: None,
            seen: Default::default(),
        }));
        state.borrow().apply_preferences(&ui);
        state.borrow().sync_models(&ui);
        state.borrow_mut().tick(&ui);
        // Keep the demo readings, then route all control actions through IPC.
        state.borrow_mut().demo = false;
        state.borrow_mut().refresh(&ui);
        state.borrow().sync_models(&ui);
        let live = ask(&connection.path, Request::Get);
        show_service(&ui, &state.borrow().data, live);
        state.borrow_mut().refresh_features(&ui);
        if view == View::WindowsAuto {
            ui.set_refresh_supported(true);
            connection.set_ac(Some(false));
            state.borrow_mut().refresh_features(&ui);
            state.borrow_mut().display.mock_panel();
            state.borrow_mut().update_refresh(&ui, false);
        }
        let urls = Rc::new(RefCell::new(Vec::new()));
        let opened = urls.clone();
        connect_callbacks(&ui, &state, move |url| {
            opened.borrow_mut().push(url.to_owned())
        });
        ui.set_page(view.page());
        if matches!(view, View::NewMode | View::EditMode) {
            ui.invoke_open_editor(
                if view == View::NewMode { -1 } else { 5 },
                view == View::EditMode,
            );
            if view == View::NewMode {
                ui.set_edit_name("Audit new".into());
            }
            let point = ui.get_edit_points().row_data(1).unwrap();
            ui.invoke_drag_point(point.temp, point.boost, true);
        }
        if view == View::Rule {
            ui.invoke_open_rule();
            ui.set_running_apps(ModelRc::new(VecModel::from(vec![
                "audit-app".into(),
                "audit-other".into(),
            ])));
            ui.set_rule_app("audit-app".into());
            ui.invoke_validate_rule("audit-app".into());
        }
        ui.show().unwrap();
        state.borrow().refresh_gpu(&ui);
        slint::platform::update_timers_and_animations();
        connection.take_lines();
        Self { ui, state, urls }
    }

    fn observable(&self) -> String {
        let u = &self.ui;
        format!(
            "{:?}",
            (
                (
                    u.get_page(),
                    u.get_theme_index(),
                    u.get_language_index(),
                    (u.get_keep_in_tray(), u.get_notify_changes()),
                    u.get_start_with_system(),
                    u.get_lower_refresh(),
                    self.state.borrow().prefs.lower_refresh
                ),
                (
                    u.get_editing(),
                    u.get_edit_name(),
                    u.get_edit_icon(),
                    u.get_edit_selected(),
                    u.get_edit_points().iter().collect::<Vec<_>>()
                ),
                (
                    u.get_adding_rule(),
                    u.get_app_search(),
                    u.get_rule_app(),
                    u.get_rule_mode(),
                    u.get_rule_valid(),
                    u.get_charge_start(),
                    u.get_charge_stop(),
                    u.get_charge_adjusted()
                ),
                (
                    u.get_chosen_mode(),
                    u.get_smart(),
                    u.get_steady(),
                    u.get_predictive(),
                    u.get_gmode(),
                    u.get_battery_limit(),
                    u.get_power_preset(),
                    u.get_keyboard_level(),
                    u.get_timeout_ac(),
                    u.get_timeout_batt(),
                    u.get_fnlock(),
                    u.get_dboost_on()
                ),
                self.state.borrow().data.clone(),
                self.urls.borrow().clone(),
                controls(u)
                    .iter()
                    .map(|(key, elem)| (
                        key.clone(),
                        elem.accessible_value(),
                        elem.accessible_checked(),
                        elem.accessible_item_selected(),
                        elem.accessible_expanded()
                    ))
                    .collect::<Vec<_>>()
            )
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Control {
    role: Role,
    label: String,
}

fn controls(ui: &AppWindow) -> Vec<(Control, ElementHandle)> {
    ui.root_element()
        .query_descendants()
        .match_predicate(|e| {
            matches!(
                e.accessible_role(),
                Some(
                    Role::Button
                        | Role::Checkbox
                        | Role::Switch
                        | Role::Combobox
                        | Role::ListItem
                        | Role::Tab
                        | Role::Slider
                        | Role::TextInput
                )
            ) && e.accessible_enabled() != Some(false)
                && (e.accessible_label().is_some() || e.accessible_enabled() == Some(true))
        })
        .find_all()
        .into_iter()
        .map(|e| {
            (
                Control {
                    role: e.accessible_role().unwrap(),
                    label: e.accessible_label().unwrap_or_default().to_string(),
                },
                e,
            )
        })
        .collect()
}

fn find(ui: &AppWindow, control: &Control) -> ElementHandle {
    let matching: Vec<_> = controls(ui)
        .into_iter()
        .filter(|(key, _)| key == control)
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "ambiguous or missing control {control:?}"
    );
    matching.into_iter().next().unwrap().1
}

fn menu_items(ui: &AppWindow, combo: &Control) -> Vec<(Control, ElementHandle)> {
    find(ui, combo)
        .query_descendants()
        .match_accessible_role(Role::ListItem)
        .find_all()
        .into_iter()
        .filter_map(|elem| {
            elem.accessible_label().map(|label| {
                (
                    Control {
                        role: Role::ListItem,
                        label: label.to_string(),
                    },
                    elem,
                )
            })
        })
        .collect()
}

fn scroll_menu(items: &[(Control, ElementHandle)]) {
    if let Some((_, elem)) = items.get(items.len() / 2) {
        // Move three rows at a time so consecutive viewport slices overlap.
        elem.scroll(0.0, -102.0);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
    }
}

fn all_menu_items(ui: &AppWindow, combo: &Control) -> Vec<Control> {
    let mut keys = Vec::new();
    loop {
        let items = menu_items(ui, combo);
        let before = keys.len();
        for (key, _) in &items {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
        if keys.len() == before {
            break;
        }
        scroll_menu(&items);
    }
    keys
}

fn reveal_menu_item(ui: &AppWindow, combo: &Control, key: &Control) -> bool {
    let mut previous = Vec::new();
    loop {
        let items = menu_items(ui, combo);
        if items.iter().any(|(item, _)| item == key) {
            return true;
        }
        let current: Vec<_> = items.iter().map(|(item, _)| item.clone()).collect();
        if current == previous {
            return false;
        }
        previous = current;
        scroll_menu(&items);
    }
}

fn expected(
    fixture: &Fixture,
    view: View,
    key: &Control,
    parent: Option<&Control>,
) -> Option<String> {
    let u = &fixture.ui;
    let label = key.label.as_str();
    let set = |mode: i32, steady: bool, predict: bool, auto: bool| {
        format!(
            "set mode={mode} steady={} predict={} auto={}",
            u8::from(steady),
            u8::from(predict),
            u8::from(auto)
        )
    };
    let mode = if u.get_chosen_mode() == 5 {
        7
    } else {
        u.get_chosen_mode()
    };
    if let Some(parent) = parent {
        return match parent.label.as_str() {
            "On AC power" => Some(format!(
                "kbd-timeout ac={label} batt={}",
                u.get_timeout_batt()
            )),
            "On battery" => Some(format!(
                "kbd-timeout ac={} batt={label}",
                u.get_timeout_ac()
            )),
            "Switch to Battery when unplugged" => Some(match label {
                "At any charge" => "battery-rule on".into(),
                _ => format!("battery-rule {}", &label[3..label.len() - 10]),
            }),
            _ => None,
        };
    }
    if key.role == Role::Button
        && view == View::Home
        && let Some(index) = [
            "Silent",
            "Balanced",
            "Gaming",
            "Render / 3D",
            "Battery",
            "Audit mode",
        ]
        .iter()
        .position(|name| *name == label)
    {
        return Some(set(
            if index == 5 { 7 } else { index as i32 },
            u.get_steady(),
            u.get_predictive(),
            u.get_smart(),
        ));
    }
    let request = match label {
        "Manual" | "Smart" | "Turn on Smart" => {
            set(mode, u.get_steady(), u.get_predictive(), label != "Manual")
        }
        "Keep steady" => set(mode, !u.get_steady(), u.get_predictive(), u.get_smart()),
        "Predictive" => set(mode, u.get_steady(), !u.get_predictive(), u.get_smart()),
        "24 h" => "history range=24h".into(),
        "7 d" => "history range=7d".into(),
        "30 d" => "history range=30d".into(),
        "Plugged in (50–60%)" => "charge start=50 stop=60".into(),
        "Balanced (75–80%)" => "charge start=75 stop=80".into(),
        "Full charge (100%)" => "charge mode=standard".into(),
        "Apply charge limit" => format!(
            "charge start={} stop={}",
            u.get_charge_start(),
            u.get_charge_stop()
        ),
        "Silent" | "Balanced" | "Max"
            if matches!(
                view,
                View::Performance | View::GMode | View::WindowsPerformance | View::WindowsGMode
            ) =>
        {
            format!("power preset={}", label.to_ascii_lowercase())
        }
        "Off" | "Low" | "High"
            if matches!(
                view,
                View::Keyboard | View::FnLock | View::WindowsKeyboard | View::WindowsFnLock
            ) =>
        {
            format!(
                "kbd level={}",
                ["Off", "Low", "High"]
                    .iter()
                    .position(|name| *name == label)
                    .unwrap()
            )
        }
        "Dynamic Boost on AC" => format!("dboost {}", if u.get_dboost_on() { "off" } else { "on" }),
        "Silent CPU preset on battery" => {
            format!(
                "power-unplug {}",
                if u.get_power_unplug() { "off" } else { "on" }
            )
        }
        "Charge to 100% once" => {
            format!(
                "charge-once {}",
                if u.get_charge_once() { "off" } else { "on" }
            )
        }
        "Turn off G-Mode when unplugged" => {
            format!(
                "gmode-unplug {}",
                if u.get_gmode_unplug() { "off" } else { "on" }
            )
        }
        "Keyboard light off on battery" => {
            format!(
                "kbd-unplug {}",
                if u.get_kbd_unplug() { "off" } else { "on" }
            )
        }
        "Fn Lock" => format!("fnlock {}", if u.get_fnlock() { "off" } else { "on" }),
        "Turn on G-Mode" => "gmode on".into(),
        "Turn off G-Mode" => "gmode off".into(),
        "Switch to Battery when unplugged" if key.role == Role::Switch => format!(
            "battery-rule {}",
            if u.get_battery_limit() > 0 {
                "off"
            } else {
                "on"
            }
        ),
        "Save" if matches!(view, View::NewMode | View::EditMode) => Request::ModeSave {
            id: (view == View::EditMode).then_some(7),
            mode: CustomMode {
                name: u.get_edit_name().to_string(),
                icon: u.get_edit_icon().to_string(),
                points: u
                    .get_edit_points()
                    .iter()
                    .map(|p| (p.temp as u8, p.boost as u8))
                    .collect(),
            },
        }
        .to_string(),
        "Delete" if view == View::EditMode => "mode-del id=7".into(),
        "Save" if view == View::Rule => "rule-add app=audit-app mode=1".into(),
        label if label.starts_with("Move ") && label.ends_with(" up") => {
            format!(
                "rule-move app={} direction=up",
                ipc::encode(&label[5..label.len() - 3])
            )
        }
        label if label.starts_with("Move ") && label.ends_with(" down") => {
            format!(
                "rule-move app={} direction=down",
                ipc::encode(&label[5..label.len() - 5])
            )
        }
        label
            if label.starts_with("Delete ")
                && matches!(
                    view,
                    View::Auto | View::Manual | View::Rule | View::WindowsAuto
                ) =>
        {
            format!("rule-del app={}", ipc::encode(&label[7..]))
        }
        _ => return None,
    };
    Some(request)
}

fn check_action(
    fixture: &Fixture,
    connection: &Connection,
    view: View,
    key: &Control,
    parent: Option<&Control>,
    failures: &mut Vec<String>,
) {
    let ui = &fixture.ui;
    // Selected navigation tabs, theme chips and curve points are intentionally idempotent.
    // Exercise them from a different selection to demonstrate their effect.
    if key.role == Role::Tab && find(ui, key).accessible_item_selected() == Some(true) {
        ui.set_page((ui.get_page() + 1) % 7);
    }
    if matches!(view, View::Settings | View::WindowsSettings)
        && key.role == Role::Button
        && matches!(key.label.as_str(), "System" | "Light" | "Dark")
    {
        ui.invoke_theme_changed(if key.label == "System" { 1 } else { 0 });
    }
    if key.label == format!("Curve point {}", ui.get_edit_selected() + 1) {
        let index = usize::from(ui.get_edit_selected() == 0);
        let point = ui.get_edit_points().row_data(index).unwrap();
        ui.invoke_drag_point(point.temp, point.boost, true);
    }
    slint::platform::update_timers_and_animations();
    let elem = find(ui, key);
    let expected = expected(fixture, view, key, parent).map(|line| format!("{line}\n"));
    connection.take_lines();
    let before = fixture.observable();
    elem.invoke_accessible_default_action();
    if key.role == Role::TextInput {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: "z".into() });
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: "z".into() });
    }
    slint::platform::update_timers_and_animations();
    let lines = connection.take_lines();
    let changed = before != fixture.observable();
    if view.windows()
        && expected
            .as_ref()
            .is_some_and(|line| line.starts_with("fnlock ") || line.starts_with("kbd-timeout "))
    {
        assert!(ui.get_pending_reboot());
    }
    if matches!(view, View::WindowsPerformance | View::WindowsGMode)
        && matches!(key.label.as_str(), "Silent" | "Balanced" | "Max")
    {
        let (ac, dc) = match key.label.as_str() {
            "Silent" => ("3000", "3000"),
            "Balanced" => ("4500", "4100"),
            _ => ("0", "0"),
        };
        assert_eq!(ui.get_freq_ac(), ac);
        assert_eq!(ui.get_freq_dc(), dc);
    }
    if view == View::WindowsHealth {
        assert!(!ui.get_pending_reboot());
    }
    let writes: Vec<_> = lines
        .iter()
        .filter(|line| {
            !matches!(
                line.as_str(),
                "get\n" | "caps\n" | "info\n" | "modes\n" | "rules\n"
            )
        })
        .collect();
    let selection_correct = match parent.map(|parent| parent.label.as_str()) {
        Some("Choose a running app") => ui.get_rule_app() == key.label,
        Some("Mode") => ui
            .get_mode_labels()
            .row_data(ui.get_rule_mode() as usize)
            .is_some_and(|label| label == key.label),
        Some("Language") => [
            "Auto",
            "English",
            "Türkçe",
            "Deutsch",
            "Español",
            "Polski",
            "Français",
            "Italiano",
            "Português (Brasil)",
            "Русский",
            "Українська",
            "日本語",
            "简体中文",
            "한국어",
            "Nederlands",
            "Čeština",
        ]
        .get(ui.get_language_index() as usize)
        .is_some_and(|label| *label == key.label),
        _ => true,
    };
    if key.label == "Lower refresh rate on battery" {
        assert!(ui.get_lower_refresh() && fixture.state.borrow().prefs.lower_refresh);
        assert!(writes.is_empty());
        assert_eq!(ui.get_refresh_battery(), 60);
        assert_eq!(ui.get_refresh_ac(), 165);
        assert_eq!(fixture.state.borrow().display.mock_rate(), 60);
    }
    let correct = expected
        .as_ref()
        .is_none_or(|line| writes.len() == 1 && writes[0] == line)
        && (key.label != "https://github.com/Berkayr/OpenG15"
            || fixture.urls.borrow().as_slice() == ["https://github.com/Berkayr/OpenG15"]);
    if !correct || !selection_correct || (!changed && writes.is_empty()) {
        failures.push(format!("{view:?} {parent:?} {key:?}: expected {expected:?}, sent {lines:?}, UI changed={changed}, selection correct={selection_correct}"));
    }
}

fn verify_inventory(fixture: &Fixture, view: View, keys: &[Control], failures: &mut Vec<String>) {
    let required: &[&str] = match view {
        View::Home => &[
            "Silent",
            "Balanced",
            "Gaming",
            "Render / 3D",
            "Battery",
            "Audit mode",
            "Manual",
            "Smart",
            "Keep steady",
            "Predictive",
        ],
        View::Fans => &[
            "New mode",
            "Duplicate Silent",
            "Duplicate Balanced",
            "Duplicate Gaming",
            "Duplicate Render / 3D",
            "Duplicate Battery",
            "Edit Audit mode",
        ],
        View::NewMode | View::EditMode => &[
            "Mode name",
            "Previous point",
            "Next point",
            "Decrease temperature",
            "Increase temperature",
            "Decrease fan power",
            "Increase fan power",
            "Add point",
            "Remove point",
            "Save",
            "Cancel",
            "🌙",
            "⚖️",
            "🎮",
            "🧊",
            "🔋",
            "🔥",
            "❄️",
            "💻",
            "🎧",
            "🎵",
            "🎬",
            "📚",
            "🌿",
            "⚡",
            "🚀",
            "🛠️",
            "🎨",
            "⭐",
            "☀️",
            "🌈",
            "💨",
            "🏠",
            "💼",
            "🌀",
        ],
        View::Auto | View::Manual | View::WindowsAuto => &[
            "Smart",
            "Manual",
            "Add app",
            "Switch to Battery when unplugged",
            "Turn off G-Mode when unplugged",
        ],
        View::Rule => &[
            "Process name",
            "Filter running apps",
            "Choose a running app",
            "Mode",
            "Save",
            "Cancel",
        ],
        View::Performance | View::GMode => &[
            "Silent",
            "Balanced",
            "Max",
            "Dynamic Boost on AC",
            if view == View::GMode {
                "Turn off G-Mode"
            } else {
                "Turn on G-Mode"
            },
        ],
        View::WindowsPerformance => &["Silent", "Balanced", "Max", "Turn on G-Mode"],
        View::WindowsGMode => &["Silent", "Balanced", "Max", "Turn off G-Mode"],
        View::Health => &[
            "24 h",
            "7 d",
            "30 d",
            "Plugged in (50–60%)",
            "Balanced (75–80%)",
            "Full charge (100%)",
            "Start at 75%",
            "Stop at 80%",
            "Apply charge limit",
            "Charge to 100% once",
        ],
        View::WindowsHealth => &[
            "24 h",
            "7 d",
            "30 d",
            "Plugged in (50–60%)",
            "Balanced (75–80%)",
            "Full charge (100%)",
            "Start at 75%",
            "Stop at 80%",
            "Apply charge limit",
        ],
        View::Keyboard | View::FnLock => {
            &["Off", "Low", "High", "On AC power", "On battery", "Fn Lock"]
        }
        View::WindowsKeyboard | View::WindowsFnLock => {
            &["Off", "Low", "High", "On AC power", "On battery", "Fn Lock"]
        }
        View::Settings | View::WindowsSettings => &[
            "Language",
            "System",
            "Light",
            "Dark",
            "Keep running in the tray",
            "Start with the system",
            "https://github.com/Berkayr/OpenG15",
        ],
    };
    let extra: &[&str] = match view {
        View::Auto => &[
            "Silent CPU preset on battery",
            "Keyboard light off on battery",
        ],
        View::Manual => &["Turn on Smart"],
        View::WindowsAuto => &["Lower refresh rate on battery"],
        View::EditMode => &["Delete", "None"],
        View::Settings => &["Notify when the mode changes"],
        _ => &[],
    };
    for &label in required.iter().chain(extra) {
        if !keys.iter().any(|key| key.label == label) {
            failures.push(format!(
                "{view:?}: required control {label:?} was not discovered"
            ));
        }
    }
    if matches!(view, View::NewMode | View::EditMode)
        && keys
            .iter()
            .filter(|key| key.label.starts_with("Curve point "))
            .count()
            != fixture.ui.get_edit_points().row_count()
    {
        failures.push(format!("{view:?}: not all curve points were discovered"));
    }
    if matches!(
        view,
        View::Auto | View::Manual | View::Rule | View::WindowsAuto
    ) {
        let state = fixture.state.borrow();
        for (index, rule) in state.data.rules.iter().enumerate() {
            let label = format!("Delete {}", rule.app());
            if !keys.iter().any(|key| key.label == label) {
                failures.push(format!(
                    "{view:?}: required control {label:?} was not discovered"
                ));
            }
            for (direction, enabled) in [
                ("up", index > 0),
                ("down", index + 1 < state.data.rules.len()),
            ] {
                let label = format!("Move {} {direction}", rule.app());
                if keys.iter().any(|key| key.label == label) != enabled {
                    failures.push(format!("{view:?}: unexpected availability of {label:?}"));
                }
            }
        }
    }
    if keys.iter().filter(|key| key.role == Role::Tab).count() != 7 {
        failures.push(format!("{view:?}: not all navigation tabs were discovered"));
    }
}

fn audit_unavailable(connection: &Connection) {
    let fixture = Fixture::new(connection, View::Home);
    let ui = &fixture.ui;
    connection.set_unsupported();
    fixture.state.borrow_mut().tick(ui);
    assert_eq!(connection.take_lines(), ["get\n"]);
    assert!(!ui.get_service_ok());
    assert_eq!(ui.get_unavailable_detail(), "Missing Alienware driver");
    for (page, disabled) in [
        (
            0,
            &[
                "Silent",
                "Balanced",
                "Gaming",
                "Render / 3D",
                "Battery",
                "Audit mode",
                "Manual",
                "Smart",
                "Keep steady",
                "Predictive",
            ][..],
        ),
        (1, &["New mode", "Duplicate Silent", "Edit Audit mode"][..]),
        (
            3,
            &[
                "Smart",
                "Manual",
                "Add app",
                "Switch to Battery when unplugged",
            ][..],
        ),
    ] {
        ui.set_page(page);
        slint::platform::update_timers_and_animations();
        let before = fixture.observable();
        for label in disabled {
            let elements = ui
                .root_element()
                .query_descendants()
                .match_predicate(|e| {
                    matches!(
                        e.accessible_role(),
                        Some(Role::Button | Role::Switch | Role::ListItem)
                    ) && e.accessible_label().is_some_and(|v| v == *label)
                })
                .find_all();
            assert!(!elements.is_empty(), "Missing disabled control {label}");
            assert!(
                elements
                    .iter()
                    .all(|element| element.accessible_enabled() == Some(false)),
                "Enabled control {label}"
            );
            for element in elements {
                element.invoke_accessible_default_action();
            }
        }
        assert_eq!(before, fixture.observable());
        assert!(connection.take_lines().is_empty());
    }
    for page in [0, 1, 2, 3, 4, 5] {
        ui.set_page(page);
        slint::platform::update_timers_and_animations();
        let enabled = controls(ui);
        assert!(
            enabled
                .iter()
                .all(|(key, _)| key.role == Role::Tab || key.label == "Report hardware"),
            "{page}: {enabled:?}",
            enabled = enabled.iter().map(|(key, _)| key).collect::<Vec<_>>()
        );
    }
    ui.set_page(0);
    slint::platform::update_timers_and_animations();
    find(
        ui,
        &Control {
            role: Role::Button,
            label: "Report hardware".into(),
        },
    )
    .invoke_accessible_default_action();
    assert_eq!(
        fixture.urls.borrow().as_slice(),
        [first_run::HARDWARE_REPORT]
    );
    first_run::Unavailable::NotInstalled.show(ui);
    slint::platform::update_timers_and_animations();
    find(
        ui,
        &Control {
            role: Role::Button,
            label: "Installation instructions".into(),
        },
    )
    .invoke_accessible_default_action();
    assert_eq!(
        fixture.urls.borrow().as_slice(),
        [first_run::HARDWARE_REPORT, first_run::INSTALL]
    );
    for windows in [false, true] {
        ui.set_windows_platform(windows);
        use first_run::Unavailable;
        for (case, link) in [
            (
                Unavailable::Unsupported("Missing driver".into()),
                Some("Report hardware"),
            ),
            (Unavailable::NotInstalled, Some("Installation instructions")),
            (Unavailable::Stopped, None),
            (Unavailable::NotResponding, None),
            (Unavailable::Unknown, None),
        ] {
            case.show(ui);
            slint::platform::update_timers_and_animations();
            let enabled = controls(ui);
            let actions: Vec<_> = enabled
                .iter()
                .filter(|(key, _)| key.role != Role::Tab)
                .map(|(key, _)| key.label.as_str())
                .collect();
            assert_eq!(
                actions,
                link.into_iter().collect::<Vec<_>>(),
                "{windows}: {case:?}"
            );
            assert_eq!(ui.get_unavailable_command().is_empty(), link.is_some());
        }
    }
    ui.set_windows_platform(cfg!(windows));
    connection.reset(true, false, false, true, false);
    fixture.state.borrow_mut().tick(ui);
    assert!(ui.get_service_ok() && ui.get_cap_charge());
    slint::platform::update_timers_and_animations();
    assert!(controls(ui).iter().any(|(key, _)| key.label == "Gaming"));
}

#[test]
fn running_app_search_keeps_manual_entry_and_filters_the_picker() {
    i_slint_backend_testing::init_no_event_loop();
    let connection = Connection::new();
    let fixture = Fixture::new(&connection, View::Rule);
    let ui = &fixture.ui;
    let search = Control {
        role: Role::TextInput,
        label: "Filter running apps".into(),
    };
    let combo = Control {
        role: Role::Combobox,
        label: "Choose a running app".into(),
    };
    let keypress = |text: &str| {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.into() });
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: text.into() });
        slint::platform::update_timers_and_animations();
    };
    find(ui, &search).invoke_accessible_default_action();
    keypress("Z");
    assert!(controls(ui).iter().all(|(key, _)| key != &combo));
    assert_eq!(
        ElementHandle::find_by_accessible_label(ui, "No matching running apps").count(),
        1
    );
    assert_eq!(ui.get_rule_app(), "audit-app");
    assert!(ui.get_rule_valid());
    keypress("\u{0008}");
    for key in ["O", "T", "H", "E", "R"] {
        keypress(key);
    }
    assert_eq!(ui.get_rule_app(), "audit-app");
    assert!(connection.take_lines().is_empty());
    find(ui, &combo).invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    let items = all_menu_items(ui, &combo);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "audit-other");
    find(ui, &items[0]).invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_rule_app(), "audit-other");
    assert!(ui.get_rule_valid());
    find(
        ui,
        &Control {
            role: Role::Button,
            label: "Save".into(),
        },
    )
    .invoke_accessible_default_action();
    assert!(
        connection
            .take_lines()
            .contains(&"rule-add app=audit-other mode=1\n".into())
    );
    assert!(!ui.get_adding_rule());
    ui.invoke_open_rule();
    ui.set_running_apps(ModelRc::new(VecModel::from(vec![
        "audit-app".into(),
        "audit-other".into(),
    ])));
    slint::platform::update_timers_and_animations();
    find(ui, &combo).invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    assert_eq!(all_menu_items(ui, &combo).len(), 2);
}

#[test]
fn every_control_has_an_effect() {
    i_slint_backend_testing::init_no_event_loop();
    let connection = Connection::new();
    let mut failures = Vec::new();
    let mut count = 0;
    for view in [View::Performance, View::WindowsPerformance] {
        let fixture = Fixture::new(&connection, view);
        let ui = &fixture.ui;
        let tray = AppTray::new().unwrap();
        fixture.state.borrow_mut().tray = Some(tray.as_weak());
        for expected in [true, false] {
            assert_ne!(ui.get_gmode(), expected);
            assert_eq!(ipc::toggle_gmode(&connection.path).unwrap(), expected);
            assert_ne!(ui.get_gmode(), expected);
            fixture.state.borrow_mut().tick(ui);
            assert_eq!(ui.get_gmode(), expected);
            assert_eq!(tray.get_gmode(), expected);
        }
    }
    for view in [
        View::Home,
        View::Fans,
        View::NewMode,
        View::EditMode,
        View::Auto,
        View::Manual,
        View::Rule,
        View::WindowsAuto,
        View::Performance,
        View::GMode,
        View::WindowsPerformance,
        View::WindowsGMode,
        View::Health,
        View::Keyboard,
        View::FnLock,
        View::WindowsHealth,
        View::WindowsKeyboard,
        View::WindowsFnLock,
        View::Settings,
        View::WindowsSettings,
    ] {
        let fixture = Fixture::new(&connection, view);
        let keys: Vec<_> = controls(&fixture.ui)
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert!(keys.len() >= 7, "missing navigation: {view:?}");
        assert!(keys.len() > 7, "no page controls found: {view:?}");
        assert!(
            keys.iter().all(|key| !key.label.is_empty()),
            "unlabelled enabled control: {view:?} {keys:?}"
        );
        assert_eq!(fixture.ui.get_conflict(), "nbfc");
        if view == View::Home {
            let warning = "Another fan controller is running: nbfc. Close it so OpenG15 can control the fans.";
            assert_eq!(
                ElementHandle::find_by_accessible_label(&fixture.ui, warning).count(),
                1
            );
        }
        if view == View::Auto {
            assert!(
                !keys
                    .iter()
                    .any(|key| key.label == "Lower refresh rate on battery")
            );
        }
        if view.windows() {
            assert!(
                fixture.ui.get_cap_charge()
                    && fixture.ui.get_cap_timeout()
                    && fixture.ui.get_cap_fnlock()
            );
            assert!(
                fixture.ui.get_cap_kbd()
                    && fixture.ui.get_cap_power()
                    && fixture.ui.get_cap_gmode()
                    && !fixture.ui.get_cap_dboost()
            );
            assert!(
                !keys
                    .iter()
                    .any(|key| matches!(key.label.as_str(), "Dynamic Boost on AC"))
            );
        }
        verify_inventory(&fixture, view, &keys, &mut failures);
        drop(fixture);
        for key in keys {
            let fixture = Fixture::new(&connection, view);
            check_action(&fixture, &connection, view, &key, None, &mut failures);
            count += 1;
            if key.role == Role::Combobox {
                let items = all_menu_items(&fixture.ui, &key);
                let expected_count = match key.label.as_str() {
                    "Language" => Some(LANGUAGES.len()),
                    "On AC power" | "On battery" => Some(TIMEOUTS.len()),
                    "Mode" => Some(6),
                    "Switch to Battery when unplugged" => Some(4),
                    "Choose a running app" => Some(2),
                    _ => None,
                };
                if items.is_empty() || expected_count.is_some_and(|count| items.len() != count) {
                    failures.push(format!(
                        "{view:?} {key:?}: expected {expected_count:?} menu items, found {items:?}"
                    ));
                }
                drop(fixture);
                for item in items {
                    let fixture = Fixture::new(&connection, view);
                    find(&fixture.ui, &key).invoke_accessible_default_action();
                    slint::platform::update_timers_and_animations();
                    if !reveal_menu_item(&fixture.ui, &key, &item) {
                        failures.push(format!("{view:?} {key:?}: could not reveal {item:?}"));
                        continue;
                    }
                    check_action(
                        &fixture,
                        &connection,
                        view,
                        &item,
                        Some(&key),
                        &mut failures,
                    );
                    count += 1;
                }
            }
        }
    }
    {
        let fixture = Fixture::new(&connection, View::Performance);
        let ui = &fixture.ui;
        let switch = Control {
            role: Role::Switch,
            label: "Dynamic Boost on AC".into(),
        };
        check_action(
            &fixture,
            &connection,
            View::Performance,
            &switch,
            None,
            &mut failures,
        );
        assert!(ui.get_dboost_on() && ui.get_dboost_active());
        connection.set_ac(Some(false));
        fixture.state.borrow_mut().refresh_features(ui);
        assert!(ui.get_dboost_on() && !ui.get_dboost_active());
        check_action(
            &fixture,
            &connection,
            View::Performance,
            &switch,
            None,
            &mut failures,
        );
        assert!(!ui.get_dboost_on());
        connection.remove_dboost();
        fixture.state.borrow_mut().refresh_features(ui);
        slint::platform::update_timers_and_animations();
        assert!(!ui.get_cap_dboost());
        assert!(!controls(ui).iter().any(|(key, _)| key == &switch));
    }
    {
        let fixture = Fixture::new(&connection, View::WindowsHealth);
        connection.lock_bios();
        fixture.state.borrow_mut().refresh_features(&fixture.ui);
        let ui = &fixture.ui;
        assert!(ui.get_bios_password_set());
        assert!(
            !ui.get_cap_charge()
                && !ui.get_cap_timeout()
                && !ui.get_cap_fnlock()
                && !ui.get_cap_kbd()
        );
        assert!(ui.get_cap_power() && ui.get_cap_gmode());
        for page in [4, 5] {
            ui.set_page(page);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                ElementHandle::find_by_accessible_label(
                    ui,
                    "BIOS settings are locked by a BIOS password."
                )
                .count(),
                1
            );
        }
    }
    for windows in [false, true] {
        let fixture = Fixture::new(&connection, View::WindowsAuto);
        let ui = &fixture.ui;
        ui.set_windows_platform(windows);
        let switch = Control {
            role: Role::Switch,
            label: "Lower refresh rate on battery".into(),
        };
        find(ui, &switch).invoke_accessible_default_action();
        assert_eq!(fixture.state.borrow().display.mock_rate(), 60);
        for (ac, rate) in [(None, 60), (Some(true), 165), (Some(false), 60)] {
            connection.set_ac(ac);
            fixture.state.borrow_mut().tick(ui);
            assert_eq!(fixture.state.borrow().display.mock_rate(), rate);
        }
        find(ui, &switch).invoke_accessible_default_action();
        assert!(!fixture.state.borrow().prefs.lower_refresh);
        assert_eq!(fixture.state.borrow().display.mock_rate(), 165);
    }
    audit_unavailable(&connection);
    let fixture = Fixture::new(&connection, View::EditMode);
    let point = find(
        &fixture.ui,
        &Control {
            role: Role::ListItem,
            label: "Curve point 2".into(),
        },
    );
    let start = point.absolute_position();
    let size = point.size();
    let before = fixture.ui.get_edit_points().row_data(1).unwrap();
    point.mock_drag(
        slint::LogicalPosition::new(
            start.x + size.width / 2.0 + 24.0,
            start.y + size.height / 2.0,
        ),
        slint::platform::PointerEventButton::Left,
    );
    if fixture.ui.get_edit_points().row_data(1).unwrap() == before {
        failures.push("EditMode: dragging curve point 2 did not change its position".into());
    }
    let fixture = Fixture::new(&connection, View::EditMode);
    let ui = &fixture.ui;
    let button = |label: &str| Control {
        role: Role::Button,
        label: label.into(),
    };
    let click = |label| {
        find(ui, &button(label)).invoke_accessible_default_action();
        slint::platform::update_timers_and_animations();
    };
    let points = || ui.get_edit_points().iter().collect::<Vec<_>>();
    let original = points();
    click("Previous point");
    assert_eq!(ui.get_edit_selected(), 0);
    assert!(
        !controls(ui)
            .iter()
            .any(|(key, _)| key == &button("Previous point"))
    );
    click("Next point");
    assert_eq!(ui.get_edit_selected(), 1);
    click("Increase temperature");
    click("Increase fan power");
    assert_eq!(
        points()[1],
        EditPoint {
            temp: 66,
            boost: 21
        }
    );
    click("Decrease temperature");
    click("Decrease fan power");
    assert_eq!(points(), original);
    let keypress = |text: &str| {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.into() });
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: text.into() });
        slint::platform::update_timers_and_animations();
    };
    find(ui, &button("Decrease temperature"))
        .mock_single_click(slint::platform::PointerEventButton::Left);
    assert_eq!(points()[1].temp, 64);
    keypress("\t");
    keypress(" ");
    keypress(" ");
    assert_eq!(points()[1].temp, 66);
    ui.invoke_drag_point(42, 1, false);
    click("Decrease temperature");
    click("Decrease fan power");
    assert_eq!(points()[1], EditPoint { temp: 41, boost: 0 });
    for label in ["Decrease temperature", "Decrease fan power"] {
        assert!(!controls(ui).iter().any(|(key, _)| key == &button(label)));
    }
    ui.invoke_drag_point(88, 59, false);
    click("Increase temperature");
    click("Increase fan power");
    assert_eq!(
        points()[1],
        EditPoint {
            temp: 89,
            boost: 60
        }
    );
    for label in ["Increase temperature", "Increase fan power"] {
        assert!(!controls(ui).iter().any(|(key, _)| key == &button(label)));
    }
    click("Next point");
    assert_eq!(ui.get_edit_selected(), 2);
    assert!(
        !controls(ui)
            .iter()
            .any(|(key, _)| key == &button("Next point"))
    );
    assert_eq!(points()[0], original[0]);
    assert_eq!(points()[2], original[2]);
    assert_eq!(
        fixture.state.borrow().data.modes[&7].points,
        vec![(40, 0), (65, 20), (90, 60)]
    );
    click("Save");
    assert_eq!(
        fixture.state.borrow().data.modes[&7].points,
        vec![(40, 0), (89, 60), (90, 60)]
    );
    assert!(!ui.get_editing());
    println!(
        "Audited {count} accessible control actions across all pages, editors and menus, plus curve dragging and precise editing"
    );
    assert!(
        failures.is_empty(),
        "Controls without the expected effect:\n{}",
        failures.join("\n")
    );
}

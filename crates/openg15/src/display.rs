//! Refresh-rate policy and ownership in the interactive UI session.
use crate::preferences::Preferences;

#[cfg(any(not(windows), test))]
mod kde;
#[cfg(all(windows, not(test)))]
mod win32;

#[derive(Clone, Debug, PartialEq, Eq)]
enum ModeDetails {
    Windows {
        depth: u32,
        orientation: u32,
        flags: u32,
    },
    Kde {
        id: String,
        millihz: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Mode {
    width: u32,
    height: u32,
    rate: u32,
    details: ModeDetails,
}

impl Mode {
    fn kde(width: u32, height: u32, id: String, millihz: u32) -> Self {
        Self {
            width,
            height,
            rate: millihz.saturating_add(500) / 1000,
            details: ModeDetails::Kde { id, millihz },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    panel: String,
    mode: Mode,
    replaced: Mode,
}

impl Change {
    fn matches(&self, panel: &Panel) -> bool {
        self.panel == panel.id && self.mode == panel.mode
    }

    pub fn parse(text: &str) -> Option<Self> {
        if let Some(text) = text.strip_prefix("kde ") {
            let mut fields = text.splitn(7, ' ');
            let width = fields.next()?.parse().ok()?;
            let height = fields.next()?.parse().ok()?;
            let mode = Mode::kde(
                width,
                height,
                fields.next()?.to_owned(),
                fields.next()?.parse().ok()?,
            );
            let replaced = Mode::kde(
                width,
                height,
                fields.next()?.to_owned(),
                fields.next()?.parse().ok()?,
            );
            let panel = fields.next()?.to_owned();
            if panel.is_empty() || mode.rate <= 1 || replaced.rate <= 1 {
                return None;
            }
            return Some(Self {
                panel,
                mode,
                replaced,
            });
        }
        // Keep the existing Windows ownership record readable across upgrades.
        let mut fields = text.splitn(8, ' ');
        let mut number = || fields.next()?.parse::<u32>().ok();
        let width = number()?;
        let height = number()?;
        let details = ModeDetails::Windows {
            depth: number()?,
            orientation: number()?,
            flags: number()?,
        };
        let mode = Mode {
            width,
            height,
            rate: number()?,
            details,
        };
        let replaced = Mode {
            rate: number()?,
            ..mode.clone()
        };
        let panel = fields.next()?.to_owned();
        if panel.is_empty() || mode.rate <= 1 || replaced.rate <= 1 {
            return None;
        }
        Some(Self {
            panel,
            mode,
            replaced,
        })
    }

    pub fn encode(&self) -> String {
        let m = &self.mode;
        match (&m.details, &self.replaced.details) {
            (
                ModeDetails::Windows {
                    depth,
                    orientation,
                    flags,
                },
                _,
            ) => format!(
                "{} {} {} {} {} {} {} {}",
                m.width,
                m.height,
                depth,
                orientation,
                flags,
                m.rate,
                self.replaced.rate,
                self.panel
            ),
            (
                ModeDetails::Kde { id, millihz },
                ModeDetails::Kde {
                    id: old_id,
                    millihz: old_millihz,
                },
            ) => format!(
                "kde {} {} {id} {millihz} {old_id} {old_millihz} {}",
                m.width, m.height, self.panel
            ),
            _ => unreachable!("Display changes retain the same backend"),
        }
    }
}

#[derive(Clone, Debug)]
struct Panel {
    id: String,
    #[cfg(not(test))]
    name: String,
    #[cfg(all(windows, not(test)))]
    device: [u16; 32],
    mode: Mode,
    modes: Vec<Mode>,
}

impl Panel {
    fn rates(&self) -> Vec<u32> {
        let mut rates: Vec<_> = self.modes.iter().map(|mode| mode.rate).collect();
        rates.sort_unstable();
        rates.dedup();
        rates
    }

    fn target(&self, ac: Option<bool>, last: Option<&Change>) -> Option<Mode> {
        if ac.is_none() {
            let change = last?;
            return (change.matches(self)
                && self.mode != change.replaced
                && self.modes.contains(&change.replaced)
                && self.modes.contains(&self.mode))
            .then(|| change.replaced.clone());
        }
        let rate = target_rate(&self.rates(), &self.mode, ac, last)?;
        self.modes.iter().find(|mode| mode.rate == rate).cloned()
    }
}

#[cfg(not(test))]
pub fn available() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(not(windows))]
    {
        kde::available()
    }
}

fn rate_pair(rates: &[u32]) -> Option<(u32, u32)> {
    let high = *rates.iter().max()?;
    let low = if high > 60 && rates.contains(&60) {
        60
    } else {
        *rates.iter().filter(|&&rate| rate >= 48).min()?
    };
    (low < high).then_some((low, high))
}

/// None for AC means explicitly disabling the setting. Unknown AC never reaches this function.
fn target_rate(
    rates: &[u32],
    current: &Mode,
    ac: Option<bool>,
    last: Option<&Change>,
) -> Option<u32> {
    if !rates.contains(&current.rate) || last.is_some_and(|change| &change.mode != current) {
        return None;
    }
    let target = match ac {
        Some(true) => rate_pair(rates)?.1,
        Some(false) => rate_pair(rates)?.0,
        None => last?.replaced.rate,
    };
    (target != current.rate && rates.contains(&target)).then_some(target)
}

#[derive(Default)]
pub struct Status {
    pub rates: Option<(u32, u32)>,
    pub error: bool,
    pub paused: bool,
}

#[derive(Default)]
pub struct Controller {
    last_ac: Option<bool>,
    observed: Option<(String, Mode)>,
    error: bool,
    #[cfg(test)]
    fake: Option<Panel>,
}

impl Controller {
    // The disabling path also serves the uninstaller, without changing the saved preference.
    pub fn restore_owned(&mut self, prefs: &mut Preferences) -> Result<(), String> {
        if prefs.refresh_change.is_none() {
            return Ok(());
        }
        let enabled = prefs.lower_refresh;
        prefs.lower_refresh = false;
        self.update(prefs, None, true);
        prefs.lower_refresh = enabled;
        if prefs.refresh_change.is_some() {
            Err("Could not restore the owned display mode. Use the same user's interactive session with the internal panel active.".into())
        } else {
            Ok(())
        }
    }

    pub fn update(&mut self, prefs: &mut Preferences, ac: Option<bool>, toggled: bool) -> Status {
        if toggled {
            prefs.refresh_paused = false;
            self.error = false;
            if prefs.lower_refresh {
                self.last_ac = None;
                self.observed = None;
            }
        }
        let panel = match self.read() {
            Ok(panel) => panel,
            Err(e) => {
                if toggled {
                    eprintln!("openg15: display: {e}");
                }
                return Status {
                    error: prefs.lower_refresh || prefs.refresh_change.is_some(),
                    paused: prefs.refresh_paused,
                    ..Status::default()
                };
            }
        };
        let Some(mut panel) = panel else {
            // An owned reduction can be restored when the same panel becomes active again.
            return Status::default();
        };
        let rates = rate_pair(&panel.rates());
        let observation = (panel.id.clone(), panel.mode.clone());
        if prefs
            .refresh_change
            .as_ref()
            .is_some_and(|c| !c.matches(&panel))
            || self
                .observed
                .as_ref()
                .is_some_and(|previous| previous != &observation)
        {
            // A manual or topology-related mode change invalidates ownership.
            prefs.refresh_change = None;
            prefs.refresh_paused = prefs.lower_refresh;
            self.error = false;
        }
        let action = if prefs.lower_refresh {
            ac.filter(|&value| {
                self.last_ac != Some(value) && rates.is_some() && !prefs.refresh_paused
            })
            .map(Some)
        } else if toggled || (prefs.refresh_change.is_some() && !self.error) {
            Some(None)
        } else {
            None
        };
        if let Some(action) = action {
            self.last_ac = action;
            self.error = false;
            if action.is_none()
                && prefs.refresh_change.as_ref().is_some_and(|c| {
                    c.replaced != panel.mode
                        && (!panel.modes.contains(&c.replaced)
                            || !panel.modes.contains(&panel.mode))
                })
            {
                self.error = true;
            }
            if let Some(target) = panel.target(action, prefs.refresh_change.as_ref()) {
                let replaced = prefs
                    .refresh_change
                    .as_ref()
                    .map_or_else(|| panel.mode.clone(), |change| change.replaced.clone());
                match self.apply(&panel, &target) {
                    Ok(()) => {
                        panel.mode = target;
                        prefs.refresh_change =
                            action.filter(|_| panel.mode != replaced).map(|_| Change {
                                panel: panel.id.clone(),
                                mode: panel.mode.clone(),
                                replaced,
                            });
                    }
                    Err(e) => {
                        eprintln!("openg15: display: {e}");
                        self.error = true;
                    }
                }
            }
        }
        if !prefs.lower_refresh {
            if action.is_some() && !self.error {
                prefs.refresh_change = None;
            }
            prefs.refresh_paused = false;
        }
        self.observed = prefs.lower_refresh.then_some((panel.id, panel.mode));
        Status {
            rates,
            error: self.error,
            paused: prefs.refresh_paused,
        }
    }

    #[cfg(not(test))]
    fn read(&self) -> Result<Option<Panel>, String> {
        #[cfg(windows)]
        {
            win32::panel()
        }
        #[cfg(not(windows))]
        {
            kde::panel()
        }
    }

    #[cfg(not(test))]
    fn apply(&mut self, panel: &Panel, mode: &Mode) -> Result<(), String> {
        #[cfg(windows)]
        {
            win32::apply(panel, mode)
        }
        #[cfg(not(windows))]
        {
            kde::apply(panel, mode)
        }
    }

    #[cfg(test)]
    fn read(&self) -> Result<Option<Panel>, String> {
        Ok(self.fake.clone())
    }

    #[cfg(test)]
    fn apply(&mut self, _: &Panel, mode: &Mode) -> Result<(), String> {
        self.fake.as_mut().unwrap().mode = mode.clone();
        Ok(())
    }

    #[cfg(test)]
    pub fn mock_rate(&self) -> u32 {
        self.fake.as_ref().unwrap().mode.rate
    }

    #[cfg(test)]
    pub fn mock_panel(&mut self) {
        let mode = Mode {
            width: 1920,
            height: 1080,
            rate: 165,
            details: ModeDetails::Windows {
                depth: 32,
                orientation: 0,
                flags: 0,
            },
        };
        self.fake = Some(Panel {
            id: "test-panel".into(),
            modes: [60, 120, 165]
                .map(|rate| Mode {
                    rate,
                    ..mode.clone()
                })
                .to_vec(),
            mode,
        });
    }
}

#[cfg(not(test))]
pub fn print_modes() {
    #[cfg(windows)]
    win32::print_modes();
    #[cfg(not(windows))]
    kde::print_modes();
}

#[cfg(not(test))]
pub fn restore_display() -> Result<(), String> {
    #[cfg(windows)]
    crate::autostart::set_enabled(false).map_err(|e| e.to_string())?;
    let path = crate::preferences::config_path().ok_or("Configuration directory unavailable")?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let mut prefs = Preferences::parse(&text);
    if prefs.refresh_change.is_some() {
        Controller::default().restore_owned(&mut prefs)?;
        prefs.save(&path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(not(test))]
pub fn test_lower_refresh() -> Result<(), String> {
    let path = crate::preferences::config_path().ok_or("Configuration directory unavailable")?;
    let mut prefs = Preferences::load(&path);
    if prefs.refresh_change.is_some() {
        return Err("An owned display change already exists".into());
    }
    let enabled = prefs.lower_refresh;
    prefs.lower_refresh = true;
    Controller::default().update(&mut prefs, Some(false), true);
    prefs.lower_refresh = enabled;
    if prefs.refresh_change.is_none() {
        return Err("Could not lower the internal panel's refresh rate".into());
    }
    prefs.save(&path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_rates_and_restore_only_owned_mode() {
        let mut controller = Controller::default();
        controller.mock_panel();
        let mode = controller.fake.unwrap().mode;
        let rates = [48, 60, 120, 165];
        assert_eq!(rate_pair(&[48, 60]), Some((48, 60)));
        assert_eq!(target_rate(&rates, &mode, Some(false), None), Some(60));
        assert_eq!(
            target_rate(
                &[47, 48, 120],
                &Mode {
                    rate: 120,
                    ..mode.clone()
                },
                Some(false),
                None
            ),
            Some(48)
        );
        assert_eq!(
            target_rate(
                &[60, 60],
                &Mode {
                    rate: 60,
                    ..mode.clone()
                },
                Some(false),
                None
            ),
            None
        );
        assert_eq!(target_rate(&[60, 120], &mode, Some(false), None), None);
        assert_eq!(
            target_rate(
                &[24, 30],
                &Mode {
                    rate: 30,
                    ..mode.clone()
                },
                Some(false),
                None
            ),
            None
        );
        assert_eq!(target_rate(&rates, &mode, None, None), None);
        let lowered = Mode {
            rate: 60,
            ..mode.clone()
        };
        let change = Change {
            panel: "panel".into(),
            mode: lowered.clone(),
            replaced: Mode {
                rate: 120,
                ..mode.clone()
            },
        };
        assert_eq!(
            target_rate(&rates, &lowered, Some(true), Some(&change)),
            Some(165)
        );
        assert_eq!(
            target_rate(&rates, &lowered, None, Some(&change)),
            Some(120)
        );
        assert_eq!(target_rate(&rates, &mode, Some(true), Some(&change)), None);
        assert_eq!(
            target_rate(
                &rates,
                &Mode {
                    width: 1280,
                    ..lowered.clone()
                },
                None,
                Some(&change)
            ),
            None
        );
        assert_eq!(Change::parse(&change.encode()), Some(change));
    }

    #[test]
    fn transitions_unknown_ac_and_manual_override() {
        let mut controller = Controller::default();
        controller.mock_panel();
        let mut prefs = Preferences::default();
        controller.update(&mut prefs, Some(false), false);
        assert_eq!(controller.fake.as_ref().unwrap().mode.rate, 165);
        prefs.lower_refresh = true;
        controller.update(&mut prefs, None, true);
        assert!(prefs.refresh_change.is_none());
        controller.update(&mut prefs, Some(false), false);
        assert_eq!(controller.fake.as_ref().unwrap().mode.rate, 60);
        controller.update(&mut prefs, Some(true), false);
        assert_eq!(controller.fake.as_ref().unwrap().mode.rate, 165);
        controller.update(&mut prefs, Some(false), false);
        controller.fake.as_mut().unwrap().mode.rate = 120;
        assert!(controller.update(&mut prefs, Some(true), false).paused);
        assert!(prefs.refresh_change.is_none());
        assert!(prefs.refresh_paused);
        let mut controller = Controller {
            fake: controller.fake,
            ..Controller::default()
        };
        assert!(controller.update(&mut prefs, Some(false), false).paused);
        prefs.lower_refresh = false;
        controller.update(&mut prefs, Some(false), true);
        assert_eq!(controller.fake.as_ref().unwrap().mode.rate, 120);
        prefs.lower_refresh = true;
        controller.update(&mut prefs, Some(false), true);
        assert_eq!(controller.fake.as_ref().unwrap().mode.rate, 60);
        // A restart reloads the ownership record from the user's preferences.
        let mut restarted = Controller {
            fake: controller.fake,
            ..Controller::default()
        };
        prefs.lower_refresh = false;
        restarted.update(&mut prefs, None, true);
        assert_eq!(restarted.fake.as_ref().unwrap().mode.rate, 120);
        assert!(prefs.refresh_change.is_none());
    }

    #[test]
    fn restore_waits_for_the_owned_internal_panel() {
        let mut controller = Controller::default();
        controller.mock_panel();
        let mut prefs = Preferences {
            lower_refresh: true,
            ..Preferences::default()
        };
        controller.update(&mut prefs, Some(false), true);
        assert_eq!(controller.mock_rate(), 60);
        let panel = controller.fake.take();
        prefs.lower_refresh = false;
        controller.update(&mut prefs, Some(true), true);
        assert!(prefs.refresh_change.is_some());
        controller.fake = panel;
        controller.update(&mut prefs, Some(true), false);
        assert_eq!(controller.mock_rate(), 165);
        assert!(prefs.refresh_change.is_none());
    }

    #[test]
    fn uninstall_restores_only_the_matching_panel_and_mode() {
        for (rate, id, expected) in [
            (60, "test-panel", 165),
            (120, "test-panel", 120),
            (60, "other-panel", 60),
        ] {
            let mut controller = Controller::default();
            controller.mock_panel();
            let mut prefs = Preferences {
                lower_refresh: true,
                ..Preferences::default()
            };
            controller.update(&mut prefs, Some(false), true);
            let panel = controller.fake.as_mut().unwrap();
            panel.id = id.into();
            panel.mode.rate = rate;
            controller.restore_owned(&mut prefs).unwrap();
            assert_eq!(controller.mock_rate(), expected);
            assert!(prefs.refresh_change.is_none());
            assert!(prefs.lower_refresh);
        }
    }

    #[test]
    fn uninstall_preserves_pending_restore_on_unavailable_panel_or_rate() {
        let mut controller = Controller::default();
        controller.mock_panel();
        let mut prefs = Preferences {
            lower_refresh: true,
            ..Preferences::default()
        };
        controller.update(&mut prefs, Some(false), true);
        let panel = controller.fake.take();
        let change = prefs.refresh_change.clone();
        assert!(controller.restore_owned(&mut prefs).is_err());
        assert_eq!(prefs.refresh_change, change);
        controller.fake = panel;
        controller
            .fake
            .as_mut()
            .unwrap()
            .modes
            .retain(|mode| mode.rate == 60);
        assert!(controller.restore_owned(&mut prefs).is_err());
        assert_eq!(prefs.refresh_change, change);
        controller
            .fake
            .as_mut()
            .unwrap()
            .modes
            .push(change.unwrap().replaced);
        controller.restore_owned(&mut prefs).unwrap();
        assert_eq!(controller.mock_rate(), 165);
        assert!(prefs.refresh_change.is_none());
    }

    #[test]
    fn returning_to_the_original_rate_releases_ownership() {
        let mut controller = Controller::default();
        controller.mock_panel();
        let mut prefs = Preferences {
            lower_refresh: true,
            ..Preferences::default()
        };
        controller.update(&mut prefs, Some(false), true);
        controller.update(&mut prefs, Some(true), false);
        assert_eq!(controller.mock_rate(), 165);
        assert!(prefs.refresh_change.is_none());
        controller.restore_owned(&mut prefs).unwrap();
        assert_eq!(controller.mock_rate(), 165);
    }

    #[test]
    fn no_active_internal_panel_or_one_rate() {
        let mut controller = Controller::default();
        let mut prefs = Preferences {
            lower_refresh: true,
            ..Preferences::default()
        };
        assert!(
            controller
                .update(&mut prefs, Some(false), true)
                .rates
                .is_none()
        );
        controller.mock_panel();
        controller
            .fake
            .as_mut()
            .unwrap()
            .modes
            .retain(|mode| mode.rate == 165);
        assert!(
            controller
                .update(&mut prefs, Some(false), false)
                .rates
                .is_none()
        );
        assert!(prefs.refresh_change.is_none());
        assert_eq!(controller.fake.as_ref().unwrap().mode.rate, 165);
    }
}

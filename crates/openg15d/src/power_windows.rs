//! Active Windows power scheme processor frequency caps and uninstall recovery.
use std::{collections::BTreeMap, fs, io, path::Path};

type Indices = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Frequencies {
    class0: Indices,
    class1: Option<Indices>,
}

impl Frequencies {
    fn fast(self) -> Indices {
        self.class1.unwrap_or(self.class0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setting {
    Class0,
    Class1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Original {
    values: Frequencies,
    preset: u8,
}

type Originals = BTreeMap<u128, Original>;

fn path(state: &Path) -> std::path::PathBuf {
    state.with_file_name("power-frequency")
}

fn load(state: &Path) -> io::Result<Originals> {
    let text = match fs::read_to_string(path(state)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Originals::new()),
        Err(e) => return Err(e),
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid power frequency backup");
    let mut originals = Originals::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [scheme, ac, dc, preset, extra @ ..] = fields.as_slice() else {
            return Err(invalid());
        };
        let class1 = match extra {
            [] => None,
            [ac, dc] => Some((
                ac.parse().map_err(|_| invalid())?,
                dc.parse().map_err(|_| invalid())?,
            )),
            _ => return Err(invalid()),
        };
        let scheme = u128::from_str_radix(scheme, 16).map_err(|_| invalid())?;
        let original = Original {
            values: Frequencies {
                class0: (
                    ac.parse().map_err(|_| invalid())?,
                    dc.parse().map_err(|_| invalid())?,
                ),
                class1,
            },
            preset: preset.parse().map_err(|_| invalid())?,
        };
        if original.preset > 2 || originals.insert(scheme, original).is_some() {
            return Err(invalid());
        }
    }
    Ok(originals)
}

fn save(state: &Path, originals: &Originals) -> io::Result<()> {
    let text: String = originals
        .iter()
        .map(|(scheme, original)| {
            let (ac, dc) = original.values.class0;
            let mut line = format!("{scheme:032x} {ac} {dc} {}", original.preset);
            if let Some((ac, dc)) = original.values.class1 {
                line.push_str(&format!(" {ac} {dc}"));
            }
            line.push('\n');
            line
        })
        .collect();
    crate::save(&path(state), &text)
}

fn values(preset: u8, original: Frequencies) -> io::Result<Frequencies> {
    match preset {
        0 | 2 => {
            let cap = if preset == 0 { 3000 } else { 0 };
            Ok(Frequencies {
                class0: (cap, cap),
                class1: original.class1.map(|_| (cap, cap)),
            })
        }
        1 => Ok(original),
        _ => Err(io::Error::other("invalid CPU power preset")),
    }
}

trait PowerScheme {
    fn active(&self) -> io::Result<u128>;
    fn read(&self, scheme: u128) -> io::Result<Frequencies>;
    fn write(&self, scheme: u128, setting: Setting, ac: bool, value: u32) -> io::Result<()>;
    fn activate(&self, scheme: u128) -> io::Result<()>;
}

fn write_caps(power: &impl PowerScheme, scheme: u128, target: Frequencies) -> io::Result<()> {
    power.write(scheme, Setting::Class0, true, target.class0.0)?;
    power.write(scheme, Setting::Class0, false, target.class0.1)?;
    if let Some((ac, dc)) = target.class1 {
        power.write(scheme, Setting::Class1, true, ac)?;
        power.write(scheme, Setting::Class1, false, dc)?;
    }
    // Reapply only the active scheme so an unrelated power plan is never selected on uninstall.
    if power.active()? == scheme {
        power.activate(scheme)?;
    }
    let actual = power.read(scheme)?;
    if actual.class0 != target.class0 || target.class1.is_some() && actual.class1 != target.class1 {
        return Err(io::Error::other("CPU frequency cap readback differs"));
    }
    Ok(())
}

fn change(power: &impl PowerScheme, state: &Path, preset: u8) -> io::Result<()> {
    let scheme = power.active()?;
    let before = power.read(scheme)?;
    let mut originals = load(state)?;
    let original = originals.entry(scheme).or_insert(Original {
        values: before,
        preset: 1,
    });
    // Legacy backups only captured class 0, so snapshot class 1 before its first write.
    if original.values.class1.is_none() {
        original.values.class1 = before.class1;
    }
    if original.values.class1.is_some() != before.class1.is_some() {
        return Err(io::Error::other("saved CPU frequency setting is missing"));
    }
    let target = values(preset, original.values)?;
    // Persist the recovery values before modifying a power plan, including on the first write.
    save(state, &originals)?;
    let result = write_caps(power, scheme, target).and_then(|()| {
        originals.get_mut(&scheme).unwrap().preset = preset;
        save(state, &originals)
    });
    if let Err(e) = result {
        if let Err(rollback) = write_caps(power, scheme, before) {
            return Err(io::Error::other(format!(
                "{e}; CPU frequency rollback failed: {rollback}"
            )));
        }
        return Err(e);
    }
    Ok(())
}

fn restore(power: &impl PowerScheme, state: &Path) -> io::Result<()> {
    let originals = load(state)?;
    let mut result = Ok(());
    for (scheme, original) in originals {
        result = result.and(write_caps(power, scheme, original.values));
    }
    result?;
    match fs::remove_file(path(state)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn read(power: &impl PowerScheme, state: &Path) -> io::Result<(Indices, i32)> {
    let scheme = power.active()?;
    let current = power.read(scheme)?;
    let originals = load(state)?;
    let preset = match originals.get(&scheme) {
        None => 1,
        Some(original) => {
            let original_values = Frequencies {
                class0: original.values.class0,
                class1: original.values.class1.or(current.class1),
            };
            [original.preset, 1, 0, 2]
                .into_iter()
                .find(|&preset| values(preset, original_values).ok() == Some(current))
                .map_or(-1, i32::from)
        }
    };
    Ok((current.fast(), preset))
}

#[cfg(windows)]
mod native {
    use super::*;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HLOCAL, LocalFree, WIN32_ERROR};
    use windows::Win32::System::Power::*;
    use windows::core::GUID;

    const PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
    const FREQUENCY: GUID = GUID::from_u128(0x75b0ae3f_bce0_45a7_8c89_c9611c25e100);
    const FREQUENCY1: GUID = GUID::from_u128(0x75b0ae3f_bce0_45a7_8c89_c9611c25e101);

    fn guid(setting: Setting) -> GUID {
        match setting {
            Setting::Class0 => FREQUENCY,
            Setting::Class1 => FREQUENCY1,
        }
    }

    pub(super) struct Native;

    fn status(code: u32) -> io::Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }

    fn read_indices(scheme: &GUID, setting: Setting) -> io::Result<Option<Indices>> {
        let frequency = guid(setting);
        let mut ac = 0;
        let mut dc = 0;
        // SAFETY: all GUIDs and output indices are initialized and live across the calls.
        unsafe {
            let code = PowerReadACValueIndex(
                None,
                Some(scheme),
                Some(&PROCESSOR),
                Some(&frequency),
                &mut ac,
            );
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            status(code.0)?;
            status(PowerReadDCValueIndex(
                None,
                Some(scheme),
                Some(&PROCESSOR),
                Some(&frequency),
                &mut dc,
            ))?;
        }
        Ok(Some((ac, dc)))
    }

    impl PowerScheme for Native {
        fn active(&self) -> io::Result<u128> {
            let mut raw = std::ptr::null_mut();
            // SAFETY: PowerGetActiveScheme initializes a LocalAlloc-owned GUID on success.
            unsafe {
                status(PowerGetActiveScheme(None, &mut raw).0)?;
                let guid = raw
                    .as_ref()
                    .ok_or_else(|| io::Error::other("missing active power scheme"))?
                    .to_u128();
                let _ = LocalFree(Some(HLOCAL(raw.cast())));
                Ok(guid)
            }
        }

        fn read(&self, scheme: u128) -> io::Result<Frequencies> {
            let scheme = GUID::from_u128(scheme);
            Ok(Frequencies {
                class0: read_indices(&scheme, Setting::Class0)?
                    .ok_or_else(|| io::Error::other("CPU frequency setting missing"))?,
                class1: read_indices(&scheme, Setting::Class1)?,
            })
        }

        fn write(&self, scheme: u128, setting: Setting, ac: bool, value: u32) -> io::Result<()> {
            let scheme = GUID::from_u128(scheme);
            let frequency = guid(setting);
            // SAFETY: all GUID pointers refer to live, initialized values.
            let code = unsafe {
                if ac {
                    PowerWriteACValueIndex(None, &scheme, Some(&PROCESSOR), Some(&frequency), value)
                } else {
                    WIN32_ERROR(PowerWriteDCValueIndex(
                        None,
                        &scheme,
                        Some(&PROCESSOR),
                        Some(&frequency),
                        value,
                    ))
                }
            };
            status(code.0)
        }

        fn activate(&self, scheme: u128) -> io::Result<()> {
            // SAFETY: the initialized GUID lives through the synchronous call.
            status(unsafe { PowerSetActiveScheme(None, Some(&GUID::from_u128(scheme))) }.0)
        }
    }
}

#[cfg(windows)]
pub fn info(state: &Path) -> io::Result<((u32, u32), i32)> {
    read(&native::Native, state)
}

#[cfg(windows)]
pub fn set(state: &Path, preset: u8) -> io::Result<()> {
    change(&native::Native, state, preset)
}

#[cfg(windows)]
pub fn restore_originals(state: &Path) -> io::Result<()> {
    restore(&native::Native, state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct FakePower {
        active: Cell<u128>,
        plans: RefCell<BTreeMap<u128, Frequencies>>,
        fail_dc: Cell<Option<Setting>>,
        activated: RefCell<Vec<u128>>,
    }

    impl PowerScheme for FakePower {
        fn active(&self) -> io::Result<u128> {
            Ok(self.active.get())
        }
        fn read(&self, scheme: u128) -> io::Result<Frequencies> {
            Ok(self.plans.borrow()[&scheme])
        }
        fn write(&self, scheme: u128, setting: Setting, ac: bool, value: u32) -> io::Result<()> {
            if !ac && self.fail_dc.get() == Some(setting) {
                self.fail_dc.set(None);
                return Err(io::Error::other("DC write failed"));
            }
            let mut plans = self.plans.borrow_mut();
            let frequencies = plans.get_mut(&scheme).unwrap();
            let pair = match setting {
                Setting::Class0 => &mut frequencies.class0,
                Setting::Class1 => frequencies.class1.as_mut().expect("absent setting written"),
            };
            if ac {
                pair.0 = value;
            } else {
                pair.1 = value;
            }
            Ok(())
        }
        fn activate(&self, scheme: u128) -> io::Result<()> {
            self.activated.borrow_mut().push(scheme);
            Ok(())
        }
    }

    const HYBRID: Frequencies = Frequencies {
        class0: (0, 3200),
        class1: Some((4500, 4100)),
    };
    const SINGLE: Frequencies = Frequencies {
        class0: (0, 0),
        class1: None,
    };

    fn fake() -> FakePower {
        FakePower {
            active: Cell::new(1),
            plans: RefCell::new(BTreeMap::from([(1, HYBRID), (2, SINGLE)])),
            fail_dc: Cell::new(None),
            activated: RefCell::new(Vec::new()),
        }
    }

    fn state(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("openg15-frequency-{}-{name}", std::process::id()))
            .join("settings")
    }

    #[test]
    fn power_presets_preserve_each_original_and_rollback_partial_writes() {
        let state = state("presets");
        let power = fake();
        assert_eq!(read(&power, &state).unwrap(), ((4500, 4100), 1));
        let silent = Frequencies {
            class0: (3000, 3000),
            class1: Some((3000, 3000)),
        };
        let max = Frequencies {
            class0: (0, 0),
            class1: Some((0, 0)),
        };
        for (preset, expected) in [(0, silent), (2, max), (1, HYBRID), (0, silent)] {
            change(&power, &state, preset).unwrap();
            assert_eq!(power.read(1).unwrap(), expected);
            assert_eq!(
                read(&power, &state).unwrap(),
                (expected.fast(), i32::from(preset))
            );
            assert_eq!(load(&state).unwrap()[&1].values, HYBRID);
        }
        // A failure after class 0 and class 1 AC changed must roll back both classes.
        for setting in [Setting::Class0, Setting::Class1] {
            power.fail_dc.set(Some(setting));
            assert!(change(&power, &state, 2).is_err());
            assert_eq!(power.read(1).unwrap(), silent);
            assert_eq!(read(&power, &state).unwrap(), ((3000, 3000), 0));
        }
        power.plans.borrow_mut().get_mut(&1).unwrap().class0.0 = 0;
        assert_eq!(read(&power, &state).unwrap(), ((3000, 3000), -1));
        power.active.set(2);
        change(&power, &state, 2).unwrap();
        assert_eq!(read(&power, &state).unwrap(), ((0, 0), 2));
        change(&power, &state, 0).unwrap();
        assert_eq!(power.read(2).unwrap().class1, None);
        power.activated.borrow_mut().clear();
        restore(&power, &state).unwrap();
        assert_eq!(power.read(1).unwrap(), HYBRID);
        assert_eq!(power.read(2).unwrap(), SINGLE);
        assert_eq!(*power.activated.borrow(), [2]);
        assert!(!path(&state).exists());
        fs::remove_dir_all(state.parent().unwrap()).unwrap();
    }

    #[test]
    fn legacy_backup_migrates_without_losing_either_original() {
        let state = state("legacy");
        let power = fake();
        power.plans.borrow_mut().get_mut(&1).unwrap().class0 = (3000, 3000);
        let legacy = "00000000000000000000000000000001 0 3200 0\n";
        crate::save(&path(&state), legacy).unwrap();
        assert_eq!(load(&state).unwrap()[&1].values.class1, None);
        assert_eq!(read(&power, &state).unwrap(), ((4500, 4100), -1));
        // Direct uninstall of a legacy backup only restores the setting it changed.
        restore(&power, &state).unwrap();
        assert_eq!(power.read(1).unwrap(), HYBRID);
        power.plans.borrow_mut().get_mut(&1).unwrap().class0 = (3000, 3000);
        crate::save(&path(&state), legacy).unwrap();
        change(&power, &state, 2).unwrap();
        assert_eq!(load(&state).unwrap()[&1].values, HYBRID);
        assert_eq!(
            fs::read_to_string(path(&state)).unwrap(),
            "00000000000000000000000000000001 0 3200 2 4500 4100\n"
        );
        change(&power, &state, 1).unwrap();
        assert_eq!(power.read(1).unwrap(), HYBRID);
        change(&power, &state, 0).unwrap();
        power.fail_dc.set(Some(Setting::Class1));
        assert!(restore(&power, &state).is_err());
        assert_eq!(load(&state).unwrap()[&1].values, HYBRID);
        restore(&power, &state).unwrap();
        assert_eq!(power.read(1).unwrap(), HYBRID);
        fs::remove_dir_all(state.parent().unwrap()).unwrap();
    }

    #[test]
    fn malformed_backups_are_rejected() {
        let state = state("malformed");
        for text in [
            "1 0 0 1 4500\n",
            "1 0 0 3\n",
            "1 0 0 1 4500 invalid\n",
            "1 0 0 1\n1 0 0 1 4500 4500\n",
        ] {
            crate::save(&path(&state), text).unwrap();
            assert_eq!(load(&state).unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
        fs::remove_dir_all(state.parent().unwrap()).unwrap();
    }
}

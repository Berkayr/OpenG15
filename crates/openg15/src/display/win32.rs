use super::{Mode, ModeDetails, Panel};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Graphics::Gdi::*;

fn active_paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>, String> {
    // The topology may change between the size query and the actual query.
    for _ in 0..3 {
        let (mut paths, mut modes) = (0, 0);
        // SAFETY: both output counts are writable.
        let result =
            unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) };
        if result != ERROR_SUCCESS {
            return Err(format!("GetDisplayConfigBufferSizes: {result}"));
        }
        let mut path_info = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        // SAFETY: buffers have the requested lengths; active-path queries require a null topology ID.
        let result = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut paths,
                path_info.as_mut_ptr(),
                &mut modes,
                mode_info.as_mut_ptr(),
                null_mut(),
            )
        };
        if result == ERROR_SUCCESS {
            path_info.truncate(paths as usize);
            return Ok(path_info);
        }
        if result != ERROR_INSUFFICIENT_BUFFER {
            return Err(format!("QueryDisplayConfig: {result}"));
        }
    }
    Err("Display topology is changing".into())
}

fn wide_text(text: &[u16]) -> String {
    String::from_utf16_lossy(&text[..text.iter().position(|&c| c == 0).unwrap_or(text.len())])
}

fn read_mode(device: &[u16; 32], index: u32) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: device is a null-terminated GDI name and mode has the required size.
    (unsafe { EnumDisplaySettingsExW(device.as_ptr(), index, &mut mode, 0) } != 0).then_some(mode)
}

fn mode_info(mode: &DEVMODEW) -> Mode {
    Mode {
        width: mode.dmPelsWidth,
        height: mode.dmPelsHeight,
        details: ModeDetails::Windows {
            depth: mode.dmBitsPerPel,
            // SAFETY: EnumDisplaySettingsExW returned a display DEVMODE, not a printer DEVMODE.
            orientation: unsafe { mode.Anonymous1.Anonymous2.dmDisplayOrientation },
            flags: unsafe { mode.Anonymous2.dmDisplayFlags },
        },
        rate: mode.dmDisplayFrequency,
    }
}

pub(super) fn panel() -> Result<Option<Panel>, String> {
    let paths = active_paths()?;
    let mut internal = paths.iter().filter(|path| {
        path.targetInfo.targetAvailable != 0
            && matches!(
                path.targetInfo.outputTechnology,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
            )
    });
    let Some(path) = internal.next() else {
        return Ok(None);
    };
    let source = path.sourceInfo;
    // A cloned GDI source drives several targets; changing it would also change an external display.
    if internal.next().is_some()
        || paths
            .iter()
            .filter(|p| {
                let adapter = p.sourceInfo.adapterId;
                adapter.HighPart == source.adapterId.HighPart
                    && adapter.LowPart == source.adapterId.LowPart
                    && p.sourceInfo.id == source.id
            })
            .count()
            != 1
    {
        return Ok(None);
    }
    let mut source_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
            adapterId: source.adapterId,
            id: source.id,
        },
        ..Default::default()
    };
    let mut target_name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        },
        ..Default::default()
    };
    // SAFETY: each C-layout packet starts with its correctly sized and typed header.
    let source_result =
        unsafe { DisplayConfigGetDeviceInfo(std::ptr::from_mut(&mut source_name).cast()) };
    let target_result =
        unsafe { DisplayConfigGetDeviceInfo(std::ptr::from_mut(&mut target_name).cast()) };
    if source_result != 0 || target_result != 0 {
        return Err(format!(
            "DisplayConfigGetDeviceInfo: source={source_result}, target={target_result}"
        ));
    }
    let device = source_name.viewGdiDeviceName;
    let id = wide_text(&target_name.monitorDevicePath);
    if id.is_empty() || device[0] == 0 || !device.contains(&0) {
        return Ok(None);
    }
    let mode = mode_info(
        &read_mode(&device, ENUM_CURRENT_SETTINGS)
            .ok_or("Could not read the current display mode")?,
    );
    if mode.rate <= 1 {
        return Ok(None);
    }
    let mut modes = Vec::new();
    for index in 0.. {
        let Some(candidate) = read_mode(&device, index) else {
            break;
        };
        let candidate = mode_info(&candidate);
        if candidate.rate > 1
            && (Mode {
                rate: mode.rate,
                ..candidate.clone()
            }) == mode
        {
            modes.push(candidate);
        }
    }
    modes.sort_by_key(|mode| mode.rate);
    modes.dedup();
    let name = wide_text(&target_name.monitorFriendlyDeviceName);
    Ok(Some(Panel {
        id,
        name,
        device,
        mode,
        modes,
    }))
}

pub(super) fn apply(expected: &Panel, target: &Mode) -> Result<(), String> {
    // Revalidate the topology and mode just before a device-specific registry update.
    let current = panel()?.ok_or("Internal display is no longer active")?;
    if current.id != expected.id
        || current.device != expected.device
        || current.mode != expected.mode
        || !current.modes.contains(target)
    {
        return Err("The display mode changed before the refresh-rate update".into());
    }
    let mut mode = read_mode(&current.device, ENUM_CURRENT_SETTINGS)
        .ok_or("Could not read the current display mode")?;
    if mode_info(&mode) != current.mode {
        return Err("The display mode changed before the refresh-rate update".into());
    }
    mode.dmFields &=
        DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYORIENTATION | DM_DISPLAYFLAGS;
    mode.dmFields |= DM_DISPLAYFREQUENCY;
    mode.dmDisplayFrequency = target.rate;
    // SAFETY: the initialized DEVMODE and GDI device name remain valid for the call.
    let result = unsafe {
        ChangeDisplaySettingsExW(
            current.device.as_ptr(),
            &mode,
            null_mut(),
            CDS_UPDATEREGISTRY,
            null(),
        )
    };
    if result != DISP_CHANGE_SUCCESSFUL {
        return Err(format!("ChangeDisplaySettingsExW: {result}"));
    }
    let actual = panel()?.ok_or("Internal display is no longer active")?;
    if actual.id != current.id || actual.mode != *target {
        return Err("Windows did not report the requested display mode".into());
    }
    Ok(())
}

pub(super) fn print_modes() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // GUI executables have no console by default; keep an inherited redirected stdout if supplied.
    unsafe {
        let output = GetStdHandle(STD_OUTPUT_HANDLE);
        if output.is_null() || output == INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    match panel() {
        Ok(Some(panel)) => {
            let mode = &panel.mode;
            let ModeDetails::Windows { depth, .. } = mode.details else {
                unreachable!()
            };
            println!(
                "Internal panel: {} ({})",
                if panel.name.is_empty() {
                    &panel.id
                } else {
                    &panel.name
                },
                wide_text(&panel.device)
            );
            println!(
                "Current mode: {}x{}, {}-bit, {} Hz",
                mode.width, mode.height, depth, mode.rate
            );
            println!("Available rates (Hz): {:?}", panel.rates());
        }
        Ok(None) => println!("No independently active internal panel"),
        Err(e) => println!("Could not query internal panel: {e}"),
    }
}

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use crate::rules::{PROCESS_SCAN_LIMIT, PROCESS_SCAN_TIME, ProcInfo};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::{Diagnostics::ToolHelp::*, Power::*, Threading::*};
use windows::core::PWSTR;

fn steam_game(pid: u32) -> bool {
    // SAFETY: the process handle is owned and closed at the end of the function.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    // SAFETY: OpenProcess returned a valid owned handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    // SAFETY: buffer and length describe writable storage and the handle is valid.
    let result = unsafe {
        QueryFullProcessImageNameW(
            HANDLE(handle.as_raw_handle()),
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
    };
    result.is_ok()
        && String::from_utf16_lossy(&buffer[..len as usize])
            .to_lowercase()
            .contains(r"\steamapps\common\")
}

pub fn scan_processes(_: &Path) -> Vec<ProcInfo> {
    // SAFETY: ToolHelp returns an owned snapshot handle or an error.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    // SAFETY: a successful snapshot handle is valid and owned.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot.0) };
    let handle = HANDLE(snapshot.as_raw_handle());
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut procs = Vec::new();
    // SAFETY: the entry size is initialized and snapshot remains alive.
    let mut next = unsafe { Process32FirstW(handle, &mut entry) };
    let deadline = std::time::Instant::now() + PROCESS_SCAN_TIME;
    while next.is_ok() && procs.len() < PROCESS_SCAN_LIMIT && std::time::Instant::now() < deadline {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
        let comm = name.strip_suffix(".exe").unwrap_or(&name).to_owned();
        procs.push(ProcInfo {
            comm,
            steam: steam_game(entry.th32ProcessID),
        });
        // SAFETY: the same valid snapshot and initialized entry are reused.
        next = unsafe { Process32NextW(handle, &mut entry) };
    }
    procs
}

pub fn on_ac(_: &Path) -> Option<bool> {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: the structure is writable and sized for GetSystemPowerStatus.
    unsafe { GetSystemPowerStatus(&mut power).ok()? };
    match power.ACLineStatus {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Charge of the battery in percent.
pub fn battery_charge(_: &Path) -> Option<u8> {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: the structure is writable and sized for GetSystemPowerStatus.
    unsafe { GetSystemPowerStatus(&mut power).ok()? };
    // Windows reports 255 when the charge is unknown.
    Some(power.BatteryLifePercent).filter(|percent| *percent <= 100)
}

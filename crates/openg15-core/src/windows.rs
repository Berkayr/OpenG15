//! Dell AWCC WMI backend for Windows.
use std::cell::Cell;
use std::io;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use windows::Win32::Foundation::RPC_E_TOO_LATE;
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::{Com::*, Variant::*, Wmi::*};

mod bios;
pub use bios::{apply_bios, read_bios};
use windows::core::{BSTR, PCWSTR, w};

use crate::ThermalProfile;
use crate::awcc;
use crate::backend::{Backend, Reading, Snapshot};

fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    fn initialize() -> windows::core::Result<Self> {
        // SAFETY: COM is initialized on the calling thread and balanced by Drop.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let apartment = Self(PhantomData);
        // SAFETY: default process security and impersonation are suitable for local WMI.
        let security = unsafe {
            CoInitializeSecurity(
                None,
                -1,
                None,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
                None,
            )
        };
        if let Err(e) = security
            && e.code() != RPC_E_TOO_LATE
        {
            return Err(e);
        }
        Ok(apartment)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this guard is thread-bound and owns one COM initialization.
        unsafe { CoUninitialize() };
    }
}

#[derive(Default)]
struct Value(VARIANT);

impl Value {
    fn uint(raw: u32) -> Self {
        Self(VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_I4,
                    Anonymous: VARIANT_0_0_0 { lVal: raw as i32 },
                    ..Default::default()
                }),
            },
        })
    }

    fn read_uint(&self) -> io::Result<u32> {
        // SAFETY: WMI initialized the VARIANT; read only the union arm matching its tag.
        unsafe {
            let v = &*self.0.Anonymous.Anonymous;
            match v.vt {
                VT_I4 => Ok(v.Anonymous.lVal as u32),
                VT_UI4 => Ok(v.Anonymous.ulVal),
                VT_UI2 => Ok(u32::from(v.Anonymous.uiVal)),
                VT_UI1 => Ok(u32::from(v.Anonymous.bVal)),
                VT_I2 => Ok(v.Anonymous.iVal as u16 as u32),
                _ => Err(error(format!(
                    "unexpected unsigned WMI VARIANT type {}",
                    v.vt.0
                ))),
            }
        }
    }

    fn read_bool(&self) -> Option<bool> {
        // SAFETY: only read the boolean union arm if the VARIANT has that type.
        unsafe {
            let v = &*self.0.Anonymous.Anonymous;
            if v.vt == VT_BOOL {
                match v.Anonymous.boolVal.0 {
                    0 => Some(false),
                    -1 => Some(true),
                    _ => None,
                }
            } else {
                None
            }
        }
    }

    fn string(&self) -> io::Result<BSTR> {
        // SAFETY: the string arm is borrowed only when the tag is VT_BSTR.
        unsafe {
            let v = &*self.0.Anonymous.Anonymous;
            if v.vt != VT_BSTR {
                return Err(error("WMI value is not a string"));
            }
            Ok(BSTR::clone(&v.Anonymous.bstrVal))
        }
    }
}

impl Drop for Value {
    fn drop(&mut self) {
        // SAFETY: the value owns its VARIANT contents, including any WMI-allocated string.
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

fn connect_namespace(namespace: &str) -> io::Result<IWbemServices> {
    // SAFETY: the calling thread owns an initialized COM apartment.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let empty = BSTR::new();
        let services = locator.ConnectServer(
            &BSTR::from(namespace),
            &empty,
            &empty,
            &empty,
            WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
            &empty,
            None,
        )?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        Ok(services)
    }
}

fn query_instances(services: &IWbemServices, query: &str) -> io::Result<IEnumWbemClassObject> {
    // SAFETY: services and the enumerator belong to the calling COM apartment.
    Ok(unsafe {
        services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(query),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?
    })
}

fn query_first(services: &IWbemServices, query: &str) -> io::Result<IWbemClassObject> {
    let instances = query_instances(services, query)?;
    // SAFETY: instances and the returned object belong to the calling COM apartment.
    unsafe {
        let mut objects = [None];
        let mut returned = 0;
        instances.Next(5000, &mut objects, &mut returned).ok()?;
        objects[0]
            .take()
            .ok_or_else(|| error("WMI instance not found"))
    }
}

fn property(object: &IWbemClassObject, name: PCWSTR) -> Option<Value> {
    let mut value = Value::default();
    // SAFETY: the object initializes the owned VARIANT output.
    unsafe { object.Get(name, 0, &mut value.0, None, None).ok()? };
    Some(value)
}

pub fn read_battery() -> crate::features::BatteryInfo {
    use crate::features::BatteryInfo;
    let Ok(_apartment) = Apartment::initialize() else {
        return BatteryInfo::default();
    };
    let wmi = connect_namespace("root\\wmi").ok();
    let query = |class: &str| {
        query_first(
            wmi.as_ref()?,
            &format!("SELECT * FROM {class} WHERE Active = TRUE"),
        )
        .ok()
    };
    let uint = |class, name| property(&query(class)?, name)?.read_uint().ok();
    let status = query("BatteryStatus");
    let flag = |name| property(status.as_ref()?, name)?.read_bool();
    let capacity = connect_namespace("root\\cimv2")
        .ok()
        .and_then(|services| {
            query_first(
                &services,
                "SELECT EstimatedChargeRemaining FROM Win32_Battery",
            )
            .ok()
        })
        .and_then(|object| property(&object, w!("EstimatedChargeRemaining")))
        .and_then(|value| value.read_uint().ok());
    BatteryInfo::from_values(
        uint("BatteryFullChargedCapacity", w!("FullChargedCapacity")),
        uint("BatteryStaticData", w!("DesignedCapacity")),
        uint("BatteryCycleCount", w!("CycleCount")),
        capacity,
        flag(w!("Charging")),
        flag(w!("Discharging")),
        flag(w!("PowerOnline")),
    )
}

struct Wmi {
    services: IWbemServices,
    class: IWbemClassObject,
    path: BSTR,
    // COM interfaces must be released before the apartment is uninitialized.
    _apartment: Apartment,
}

impl Wmi {
    fn connect(namespace: &str, class_name: &str) -> io::Result<Self> {
        let apartment = Apartment::initialize()?;
        let services = connect_namespace(namespace)?;
        let instance = query_first(&services, &format!("SELECT * FROM {class_name}"))?;
        // SAFETY: COM is initialized; all interface outputs and strings are owned by this scope.
        let (class, path) = unsafe {
            let mut path = Value::default();
            instance.Get(w!("__PATH"), 0, &mut path.0, None, None)?;
            let mut class = None;
            services.GetObject(
                &BSTR::from(class_name),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut class),
                None,
            )?;
            (
                class.ok_or_else(|| error("WMI class not found"))?,
                path.string()?,
            )
        };
        Ok(Self {
            services,
            class,
            path,
            _apartment: apartment,
        })
    }

    fn invoke(
        &self,
        method: &str,
        params: &[(PCWSTR, Value)],
        result_name: PCWSTR,
    ) -> io::Result<u32> {
        let mut input = None;
        let mut output = None;
        let mut out_signature = None;
        let method = BSTR::from(method);
        let mut result = Value::default();
        // SAFETY: interfaces belong to this COM apartment and all arguments live through the synchronous call.
        unsafe {
            self.class
                .GetMethod(PCWSTR(method.as_ptr()), 0, &mut input, &mut out_signature)?;
            let input = input
                .ok_or_else(|| error("missing WMI input signature"))?
                .SpawnInstance(0)?;
            for (name, value) in params {
                input.Put(*name, 0, &value.0, 0)?;
            }
            self.services.ExecMethod(
                &self.path,
                &method,
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                &input,
                Some(&mut output),
                None,
            )?;
            output
                .ok_or_else(|| error("missing WMI method result"))?
                .Get(result_name, 0, &mut result.0, None, None)?;
        }
        result.read_uint()
    }
}

pub struct WindowsBackend {
    wmi: Wmi,
    fans: Vec<u8>,
    sensors: Vec<u8>,
    balanced: Cell<Option<u8>>,
    gmode: Cell<bool>,
    trace: bool,
}

const AWCC_NAMESPACE: &str = "root\\WMI";
const AWCC_CLASS: &str = "AWCCWmiMethodFunction";

fn connect_awcc() -> io::Result<Wmi> {
    Wmi::connect(AWCC_NAMESPACE, AWCC_CLASS).map_err(|e| {
        // WMI returns HRESULTs rather than plain Win32 error codes.
        let kind = match e.raw_os_error().map(|code| code as u32) {
            Some(0x80070005 | 0x80041003) => io::ErrorKind::PermissionDenied,
            _ => e.kind(),
        };
        io::Error::new(kind, format!("{AWCC_NAMESPACE}:{AWCC_CLASS}: {e}"))
    })
}

impl WindowsBackend {
    pub fn detect(trace: bool) -> io::Result<Self> {
        let mut backend = Self {
            wmi: connect_awcc()?,
            fans: Vec::new(),
            sensors: Vec::new(),
            balanced: Cell::new(None),
            gmode: Cell::new(false),
            trace,
        };
        for fan in awcc::FAN_IDS {
            let Ok(count @ 1..=256) = backend.call("GetFanSensors", awcc::sensor_count_arg(fan))
            else {
                continue;
            };
            backend.fans.push(fan);
            for index in 0..count {
                if let Ok(sensor) =
                    backend.call("GetFanSensors", awcc::sensor_arg(fan, index as u8))
                    && let Ok(sensor) = u8::try_from(sensor)
                    && !backend.sensors.contains(&sensor)
                {
                    backend.sensors.push(sensor);
                }
            }
        }
        if backend.fans.is_empty() {
            return Err(error("no AWCC fans detected"));
        }
        if trace {
            println!(
                "AWCC fan IDs: {:02x?}, sensor IDs: {:02x?}",
                backend.fans, backend.sensors
            );
        }
        Ok(backend)
    }

    fn call(&self, method: &str, arg: u32) -> io::Result<u32> {
        let raw = self
            .wmi
            .invoke(method, &[(w!("arg2"), Value::uint(arg))], w!("argr"));
        if self.trace {
            match &raw {
                Ok(value) => {
                    println!("WMI {method}(arg2={arg:#010x}) -> argr={value:#010x} ({value})")
                }
                Err(e) => println!("WMI {method}(arg2={arg:#010x}) -> {e}"),
            }
        }
        awcc::result(raw?).ok_or_else(|| error(format!("{method}({arg:#x}) returned UINT32_MAX")))
    }

    fn control(&self, arg: u32) -> io::Result<()> {
        let raw = self.call("Thermal_Control", arg)?;
        if raw == 0 {
            Ok(())
        } else {
            Err(error(format!("Thermal_Control({arg:#x}) returned {raw}")))
        }
    }

    pub fn choices(&self) -> Vec<ThermalProfile> {
        vec![ThermalProfile::Balanced, ThermalProfile::Custom]
    }
}

impl Backend for WindowsBackend {
    fn snapshot(&self) -> Snapshot {
        let temps = self
            .sensors
            .iter()
            .filter_map(|&id| {
                let raw = self
                    .call("Thermal_Information", awcc::temperature_arg(id))
                    .ok()?;
                Some(Reading {
                    label: awcc::sensor_label(id),
                    value: awcc::temperature(raw)?,
                })
            })
            .collect();
        let fans = self
            .fans
            .iter()
            .filter_map(|&id| {
                let raw = self.call("Thermal_Information", awcc::rpm_arg(id)).ok()?;
                Some(Reading {
                    label: format!("Fan {id:#04x}"),
                    value: raw as f32,
                })
            })
            .collect();
        let profile = self
            .call("Thermal_Information", awcc::CURRENT_MODE)
            .ok()
            .and_then(awcc::profile);
        let boost = self
            .fans
            .iter()
            .filter_map(|&id| {
                let raw = self
                    .call("Thermal_Information", awcc::read_boost_arg(id))
                    .ok()?;
                u8::try_from(raw).ok()
            })
            .collect();
        Snapshot {
            temps,
            fans,
            profile,
            boost,
            gpu_awake: None,
        }
    }

    fn set_profile(&self, profile: ThermalProfile) -> io::Result<()> {
        let result = match profile {
            ThermalProfile::Custom => self.control(awcc::mode_arg(awcc::CUSTOM)),
            ThermalProfile::Performance => self.control(awcc::mode_arg(awcc::GMODE)),
            ThermalProfile::Balanced => {
                if let Some(mode) = self.balanced.get() {
                    self.control(awcc::mode_arg(mode))
                } else if self.control(awcc::mode_arg(awcc::USTT_BALANCED)).is_ok() {
                    self.balanced.set(Some(awcc::USTT_BALANCED));
                    Ok(())
                } else {
                    self.control(awcc::mode_arg(awcc::BALANCED))?;
                    self.balanced.set(Some(awcc::BALANCED));
                    Ok(())
                }
            }
            _ => Err(error("unsupported AWCC thermal profile")),
        };
        if result.is_ok() {
            self.gmode.set(profile == ThermalProfile::Performance);
        }
        result
    }

    fn set_boost(&self, boost: u8) -> io::Result<()> {
        let mut result = Ok(());
        for &fan in &self.fans {
            let call = self.control(awcc::boost_arg(fan, boost));
            result = result.and(call);
        }
        result
    }

    fn restore_defaults(&self) -> io::Result<()> {
        // Leave firmware G-Mode before any manual fan command; Balanced owns the fans.
        if self.gmode.get()
            || self.call("Thermal_Information", awcc::CURRENT_MODE).ok()
                == Some(u32::from(awcc::GMODE))
        {
            return self.set_profile(ThermalProfile::Balanced);
        }
        // Match the reference controller's release order so firmware gets the final say.
        let boost = self.set_boost(0);
        let profile = self.set_profile(ThermalProfile::Balanced);
        boost.and(profile)
    }
}

pub fn set_app_id() -> windows::core::Result<()> {
    // SAFETY: the application ID is a static, null-terminated string.
    unsafe {
        windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(w!("OpenG15.Desktop"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::VARIANT_BOOL;

    #[test]
    fn battery_wmi_variant_types() {
        let capacity = Value(VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_UI2,
                    Anonymous: VARIANT_0_0_0 { uiVal: 78 },
                    ..Default::default()
                }),
            },
        });
        assert_eq!(capacity.read_uint().unwrap(), 78);
        assert_eq!(Value::uint(47000).read_uint().unwrap(), 47000);
        assert_eq!(Value::uint(u32::MAX).read_uint().unwrap(), u32::MAX);
        for (raw, expected) in [(0, Some(false)), (-1, Some(true)), (1, None)] {
            let flag = Value(VARIANT {
                Anonymous: VARIANT_0 {
                    Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                        vt: VT_BOOL,
                        Anonymous: VARIANT_0_0_0 {
                            boolVal: VARIANT_BOOL(raw),
                        },
                        ..Default::default()
                    }),
                },
            });
            assert_eq!(flag.read_bool(), expected);
            assert!(flag.read_uint().is_err());
        }
        assert!(Value::default().read_uint().is_err());
        assert_eq!(Value::default().read_bool(), None);
    }
}

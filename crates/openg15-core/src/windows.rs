//! Dell AWCC WMI backend for Windows.
use std::cell::{Cell, RefCell};
use std::io;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use windows::Win32::Foundation::RPC_E_TOO_LATE;
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::{Com::*, Variant::*, Wmi::*};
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
                _ => Err(error(format!("unexpected argr VARIANT type {}", v.vt.0))),
            }
        }
    }

    fn string(&self) -> io::Result<BSTR> {
        // SAFETY: the string arm is borrowed only when the tag is VT_BSTR.
        unsafe {
            let v = &*self.0.Anonymous.Anonymous;
            if v.vt != VT_BSTR {
                return Err(error("WMI instance path is not a string"));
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

struct Wmi {
    services: IWbemServices,
    class: IWbemClassObject,
    path: BSTR,
    // COM interfaces must be released before the apartment is uninitialized.
    _apartment: Apartment,
}

impl Wmi {
    fn connect() -> io::Result<Self> {
        let apartment = Apartment::initialize()?;
        // SAFETY: COM is initialized; all interface outputs and strings are owned by this scope.
        let (services, class, path) = unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let empty = BSTR::new();
            let services = locator.ConnectServer(
                &BSTR::from("root\\WMI"),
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
            let instances = services.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT * FROM AWCCWmiMethodFunction"),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )?;
            let mut objects = [None];
            let mut returned = 0;
            instances.Next(5000, &mut objects, &mut returned).ok()?;
            let instance = objects[0]
                .take()
                .ok_or_else(|| error("AWCC WMI instance not found"))?;
            let mut path = Value::default();
            instance.Get(w!("__PATH"), 0, &mut path.0, None, None)?;
            let mut class = None;
            services.GetObject(
                &BSTR::from("AWCCWmiMethodFunction"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut class),
                None,
            )?;
            (
                services,
                class.ok_or_else(|| error("AWCC WMI class not found"))?,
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

    fn call(&self, method: &str, arg: u32) -> io::Result<u32> {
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
                .ok_or_else(|| error("missing AWCC input signature"))?
                .SpawnInstance(0)?;
            input.Put(w!("arg2"), 0, &Value::uint(arg).0, 0)?;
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
                .ok_or_else(|| error("missing AWCC method result"))?
                .Get(w!("argr"), 0, &mut result.0, None, None)?;
        }
        result.read_uint()
    }
}

pub struct WindowsBackend {
    wmi: Wmi,
    fans: Vec<u8>,
    sensors: Vec<u8>,
    balanced: Cell<Option<u8>>,
    boost: RefCell<Vec<u8>>,
    trace: bool,
}

impl WindowsBackend {
    pub fn detect(trace: bool) -> io::Result<Self> {
        let mut backend = Self {
            wmi: Wmi::connect()?,
            fans: Vec::new(),
            sensors: Vec::new(),
            balanced: Cell::new(None),
            boost: RefCell::new(Vec::new()),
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
        let raw = self.wmi.call(method, arg);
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
        Snapshot {
            temps,
            fans,
            profile,
            boost: self.boost.borrow().clone(),
        }
    }

    fn set_profile(&self, profile: ThermalProfile) -> io::Result<()> {
        match profile {
            ThermalProfile::Custom => self.control(awcc::mode_arg(awcc::CUSTOM)),
            ThermalProfile::Balanced => {
                if let Some(mode) = self.balanced.get() {
                    return self.control(awcc::mode_arg(mode));
                }
                if self.control(awcc::mode_arg(awcc::USTT_BALANCED)).is_ok() {
                    self.balanced.set(Some(awcc::USTT_BALANCED));
                    return Ok(());
                }
                self.control(awcc::mode_arg(awcc::BALANCED))?;
                self.balanced.set(Some(awcc::BALANCED));
                Ok(())
            }
            _ => Err(error("unsupported AWCC thermal profile")),
        }
    }

    fn set_boost(&self, boost: u8) -> io::Result<()> {
        let mut result = Ok(());
        for &fan in &self.fans {
            let call = self.control(awcc::boost_arg(fan, boost));
            result = result.and(call);
        }
        if result.is_ok() {
            *self.boost.borrow_mut() = vec![boost.min(100); self.fans.len()];
        }
        result
    }

    fn restore_defaults(&self) -> io::Result<()> {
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

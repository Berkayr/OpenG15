//! Agentless Dell BIOS WMI. All calls run on the service's feature worker.
use super::*;
use crate::feature_windows::{
    AC, Attribute, AttributeStore, BATT, BiosCache, BiosFeatures, FN, KBD, MODE, START, STOP,
    Security, password_query,
};
use crate::features::Command;
use windows::Win32::System::Ole::{
    SafeArrayCreateVector, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound,
    SafeArrayGetUBound,
};

const BIOS: &str = "root\\dcim\\sysman\\biosattributes";
const SECURITY: &str = "root\\dcim\\sysman\\wmisecurity";

impl Value {
    fn text(value: &str) -> Self {
        Self(VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_BSTR,
                    Anonymous: VARIANT_0_0_0 {
                        bstrVal: ManuallyDrop::new(BSTR::from(value)),
                    },
                    ..Default::default()
                }),
            },
        })
    }

    fn empty_bytes() -> io::Result<Self> {
        // SAFETY: the empty SAFEARRAY is owned by the returned VARIANT and freed by VariantClear.
        let array = unsafe { SafeArrayCreateVector(VT_UI1, 0, 0) };
        if array.is_null() {
            return Err(error("could not allocate WMI security handle"));
        }
        Ok(Self(VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_ARRAY | VT_UI1,
                    Anonymous: VARIANT_0_0_0 { parray: array },
                    ..Default::default()
                }),
            },
        }))
    }

    fn strings(&self) -> io::Result<Vec<String>> {
        // SAFETY: the tagged one-dimensional SAFEARRAY belongs to this VARIANT.
        // SafeArrayGetElement copies each BSTR to an independently owned value.
        unsafe {
            let v = &*self.0.Anonymous.Anonymous;
            if v.vt != VT_ARRAY | VT_BSTR {
                return Err(error("WMI options are not a string array"));
            }
            let array = v.Anonymous.parray;
            if array.is_null() || SafeArrayGetDim(array) != 1 {
                return Err(error("invalid WMI options array"));
            }
            let min = SafeArrayGetLBound(array, 1)?;
            let max = SafeArrayGetUBound(array, 1)?;
            let mut options = Vec::new();
            for i in min..=max {
                let mut value = BSTR::new();
                SafeArrayGetElement(array, &i, (&mut value as *mut BSTR).cast())?;
                options.push(value.to_string());
            }
            Ok(options)
        }
    }

    fn bios_uint(&self) -> Option<u32> {
        self.read_uint()
            .ok()
            .or_else(|| self.string().ok()?.to_string().parse().ok())
    }

    fn password_flag(&self) -> Option<bool> {
        self.read_bool().or_else(|| match self.bios_uint()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        })
    }
}

fn password_state() -> Security {
    let Ok(services) = connect_namespace(SECURITY) else {
        return Security::Unknown;
    };
    let flag = |name| {
        let object = query_first(&services, &password_query(name)).ok()?;
        property(&object, w!("IsPasswordSet"))?.password_flag()
    };
    Security::from_flags(flag("Admin"), flag("System"))
}

fn attribute(object: &IWbemClassObject, integer: bool) -> Option<Attribute> {
    let current = property(object, w!("CurrentValue"))?;
    if integer {
        let number = |name| property(object, name)?.bios_uint();
        Some(Attribute::Integer {
            current: current.bios_uint()?,
            min: number(w!("LowerBound"))?,
            max: number(w!("UpperBound"))?,
            step: number(w!("ScalarIncrement"))?,
        })
    } else {
        Some(Attribute::Enumeration {
            current: current.string().ok()?.to_string(),
            options: property(object, w!("PossibleValue"))?.strings().ok()?,
        })
    }
}

fn query_all(services: &IWbemServices, query: &str) -> io::Result<Vec<IWbemClassObject>> {
    let instances = query_instances(services, query)?;
    let mut result = Vec::new();
    loop {
        let mut objects = [const { None }; 32];
        let mut returned = 0;
        // SAFETY: the enumerator and owned output slots belong to this COM apartment.
        let status = unsafe { instances.Next(10000, &mut objects, &mut returned) };
        status.ok()?;
        if status.0 == WBEM_S_TIMEDOUT.0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "BIOS WMI enumeration timed out",
            ));
        }
        result.extend(objects.into_iter().flatten());
        if status.0 == WBEM_S_FALSE.0 {
            return Ok(result);
        }
        if returned == 0 {
            return Err(error("incomplete BIOS WMI enumeration"));
        }
    }
}

impl AttributeStore for Wmi {
    fn snapshot(&mut self) -> io::Result<BiosFeatures> {
        let mut features = BiosFeatures {
            security: password_state(),
            ..BiosFeatures::default()
        };
        // Dell scans the entire class even for a filtered AttributeName query.
        for (query, names, integer) in [
            (
                "SELECT * FROM EnumerationAttribute",
                [MODE, AC, BATT, FN, KBD].as_slice(),
                false,
            ),
            (
                "SELECT * FROM IntegerAttribute",
                [START, STOP].as_slice(),
                true,
            ),
        ] {
            for object in query_all(&self.services, query)? {
                let name = property(&object, w!("AttributeName"))
                    .and_then(|v| v.string().ok())
                    .ok_or_else(|| error("missing BIOS AttributeName"))?;
                let name = name.to_string();
                let Some(&name) = names.iter().find(|&&candidate| candidate == name) else {
                    continue;
                };
                if property(&object, w!("IsReadOnly"))
                    .is_some_and(|v| v.read_bool() == Some(true) || v.bios_uint() == Some(1))
                {
                    continue;
                }
                let value = attribute(&object, integer)
                    .ok_or_else(|| error(format!("unreadable BIOS attribute {name}")))?;
                if name == KBD
                    && let Attribute::Enumeration { current, options } = &value
                    && let Some(pending) = property(&object, w!("PendingValue"))
                        .and_then(|v| v.string().ok())
                        .map(|v| v.to_string())
                {
                    features.keyboard_pending = pending != *current && options.contains(&pending);
                }
                features.attributes.insert(name, value);
            }
        }
        Ok(features)
    }

    fn set(&mut self, name: &str, value: &str) -> io::Result<()> {
        let status = self.invoke(
            "SetAttribute",
            &[
                (w!("AttributeName"), Value::text(name)),
                (w!("AttributeValue"), Value::text(value)),
                (w!("SecHandle"), Value::empty_bytes()?),
                (w!("SecHndCount"), Value::uint(0)),
                (w!("SecType"), Value::uint(0)),
            ],
            w!("Status"),
        )? as i32;
        if status != 0 {
            return Err(error(format!(
                "SetAttribute {name} returned Status {status}"
            )));
        }
        Ok(())
    }
}

pub fn read_bios(cache: &mut BiosCache) -> io::Result<()> {
    match Wmi::connect(BIOS, "BIOSAttributeInterface") {
        Ok(mut wmi) => cache.refresh(&mut wmi),
        Err(e) => cache.update(Err(e)),
    }
}

pub fn apply_bios(cache: &mut BiosCache, command: &Command) -> io::Result<()> {
    let mut wmi = match Wmi::connect(BIOS, "BIOSAttributeInterface") {
        Ok(wmi) => wmi,
        Err(e) => return cache.update(Err(e)),
    };
    cache.apply(&mut wmi, command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bios_method_values() {
        assert_eq!(
            Value::text("Custom").string().unwrap().to_string(),
            "Custom"
        );
        assert_eq!(Value::text("95").bios_uint(), Some(95));
        assert_eq!(Value::uint(50).bios_uint(), Some(50));
        let handle = Value::empty_bytes().unwrap();
        // SAFETY: the empty byte array is owned by the live VARIANT.
        unsafe {
            let v = &*handle.0.Anonymous.Anonymous;
            assert_eq!(v.vt, VT_ARRAY | VT_UI1);
            let array = v.Anonymous.parray;
            assert_eq!(SafeArrayGetDim(array), 1);
            assert_eq!(SafeArrayGetLBound(array, 1).unwrap(), 0);
            assert_eq!(SafeArrayGetUBound(array, 1).unwrap(), -1);
        }
    }

    #[test]
    fn password_flag_parsing() {
        for (value, expected) in [
            (Value::uint(0), Some(false)),
            (Value::uint(1), Some(true)),
            (Value::text("0"), Some(false)),
            (Value::text("1"), Some(true)),
            (Value::uint(2), None),
            (Value::text(""), None),
            (Value::default(), None),
        ] {
            assert_eq!(value.password_flag(), expected);
        }
    }
}

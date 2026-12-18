//! The active Windows time zone from the registry.

use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;

use super::{rule_from_tzi, rule_from_windows, LocalZone};

const ZONE_DATABASE: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones";

pub(super) fn load_system_zone() -> Option<LocalZone> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey("SYSTEM\\CurrentControlSet\\Control\\TimeZoneInformation")
        .ok()?;
    let dword = |name: &str| key.get_value::<u32, _>(name).ok().map(|v| v as i32);
    let raw = |name: &str| {
        key.get_raw_value(name)
            .map(|v| v.bytes.into_owned())
            .unwrap_or_default()
    };
    let rule = match dword("Bias") {
        Some(bias) => rule_from_windows(
            bias,
            dword("StandardBias").unwrap_or(0),
            dword("DaylightBias").unwrap_or(0),
            &raw("StandardStart"),
            &raw("DaylightStart"),
            dword("DynamicDaylightTimeDisabled").unwrap_or(0) != 0,
        ),
        // Wine keeps only the zone's name here; its rules are in the zone database.
        None => {
            let name: String = key.get_value("TimeZoneKeyName").ok()?;
            if name.is_empty() || name.contains('\\') {
                return None;
            }
            let zone = hklm.open_subkey(format!("{ZONE_DATABASE}\\{name}")).ok()?;
            rule_from_tzi(&zone.get_raw_value("TZI").ok()?.bytes)?
        }
    };
    Some(LocalZone {
        transitions: Vec::new(),
        initial_offset: rule.std_offset,
        rule: Some(rule),
    })
}

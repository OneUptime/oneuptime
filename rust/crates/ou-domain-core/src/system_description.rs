//! What a device's system description, the `sysDescr` it answers on SNMP, says of it: who made
//! it, its model and the software it runs (Node's `SystemDescriptionUtil`).

use crate::js_pattern::JsPattern;
use ou_model_hooks::js;
use std::sync::LazyLock;

/// How much of a description is read, in UTF-16 units (`MAX_SYSTEM_DESCRIPTION_LENGTH`).
const MAX_DESCRIPTION_LENGTH: usize = 1024;
/// The longest a fact is: what is longer is a sentence (`MAX_FACT_LENGTH`).
const MAX_FACT_LENGTH: usize = 80;

const MERAKI: &str = "Cisco Meraki";
/// Where Cisco's own systems write their release.
const CISCO_VERSION: &str = r"\bVersion\s{1,4}(\d[^\s,[\]]{0,39})";
const HUAWEI_VERSION: &str = r"\bVersion\s{1,4}(\d[\w.]{0,20})(?:\s{1,4}\(([^)]{1,60})\))?";

/// What a system description says (`SystemDescriptionFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SystemDescriptionFacts {
    /// Who made the device.
    pub(crate) manufacturer: Option<&'static str>,
    /// Its model.
    pub(crate) model: Option<String>,
    /// The software it runs.
    pub(crate) operating_system: Option<&'static str>,
    /// The release of that software.
    pub(crate) os_version: Option<String>,
    /// The release of its firmware, when the description tells it apart.
    pub(crate) firmware_version: Option<String>,
}

/// Where a description says a fact.
enum Place {
    /// In a group of the pattern the description was known by.
    Group(usize),
    /// In a group of another pattern.
    Elsewhere(JsPattern, usize),
}

/// One shape of description, and where such a one says what (`SystemDescriptionRule`).
struct Platform {
    shape: JsPattern,
    manufacturer: Option<&'static str>,
    operating_system: Option<&'static str>,
    /// The first of these that is there.
    model: Vec<Place>,
    os_version: Option<Place>,
    /// Its build, and the word before the number.
    build: Option<(Place, &'static str)>,
    firmware_version: Option<Place>,
}

fn elsewhere(source: &str, group: usize) -> Place {
    Place::Elsewhere(JsPattern::new(source), group)
}

/// A platform known by `shape` that says nothing yet.
fn platform(shape: &str) -> Platform {
    Platform {
        shape: JsPattern::new(shape),
        manufacturer: None,
        operating_system: None,
        model: Vec::new(),
        os_version: None,
        build: None,
        firmware_version: None,
    }
}

/// One of Cisco's own systems (`ciscoRule`).
fn cisco(shape: &str, operating_system: &'static str, os_version: Place) -> Platform {
    Platform {
        manufacturer: Some("Cisco"),
        operating_system: Some(operating_system),
        os_version: Some(os_version),
        ..platform(shape)
    }
}

/// A switch of HPE's older line, by the names it was sold under (`HPE_SWITCH`).
fn hpe_switch(names: &str, manufacturer: &'static str) -> Platform {
    Platform {
        manufacturer: Some(manufacturer),
        operating_system: Some("ArubaOS-Switch"),
        model: vec![Place::Group(1)],
        os_version: Some(Place::Group(2)),
        firmware_version: Some(Place::Group(3)),
        ..platform(&format!(
            r"^(?:{names})\s{{1,4}}([^,]{{1,80}}?)(?:\s+Switch)?,\s{{0,4}}revision\s{{1,4}}([^\s,]{{1,40}})(?:,\s{{0,4}}ROM\s{{1,4}}([^\s,(]{{1,40}}))?"
        ))
    }
}

/// A computer's system, which names no maker, and its release (`FREEBSD`, `LINUX_BARE`).
fn computer(shape: &str, operating_system: &'static str) -> Platform {
    Platform {
        operating_system: Some(operating_system),
        os_version: Some(Place::Group(1)),
        ..platform(shape)
    }
}

/// The shapes known, in the order they are tried (`RULES`).
static PLATFORMS: LazyLock<Vec<Platform>> = LazyLock::new(|| {
    vec![
        Platform {
            manufacturer: Some(MERAKI),
            model: vec![Place::Group(1)],
            ..platform(
                r"^=?(?:Cisco\s{1,4})?Meraki\s{1,4}([A-Za-z]{1,4}\d{1,4}[A-Za-z0-9+-]{0,24})",
            )
        },
        Platform {
            manufacturer: Some(MERAKI),
            model: vec![Place::Group(1)],
            ..platform(
                r"^=?Cisco Wireless\s{1,4}(CW\d{4}[A-Za-z0-9+-]{0,24})\s{1,4}Cloud Managed\b",
            )
        },
        cisco(
            r"Cisco Firepower Threat Defense,?\s{1,4}Version\s{1,4}([^\s,]{1,40})",
            "Cisco Firepower Threat Defense",
            Place::Group(1),
        ),
        cisco(
            r"Cisco Adaptive Security Appliance Version\s{1,4}([^\s,]{1,40})",
            "Cisco ASA",
            Place::Group(1),
        ),
        cisco(r"\bNX-OS\b", "Cisco NX-OS", elsewhere(CISCO_VERSION, 1)),
        cisco(r"\bIOS XR\b", "Cisco IOS XR", elsewhere(CISCO_VERSION, 1)),
        cisco(
            r"\bIOS[- ]XE\b|^Cisco IOS Software \[[A-Za-z]{2,20}\]",
            "Cisco IOS XE",
            elsewhere(CISCO_VERSION, 1),
        ),
        cisco(
            r"\bCisco IOS Software\b|\bCisco Internetwork Operating System\b|\bIOS \(tm\)",
            "Cisco IOS",
            elsewhere(CISCO_VERSION, 1),
        ),
        Platform {
            manufacturer: Some("Juniper"),
            operating_system: Some("Junos OS"),
            model: vec![Place::Group(1)],
            os_version: Some(elsewhere(r"(?i:\bJUNOS\s{1,4}(\d[^\s,]{0,39}))", 1)),
            ..platform(r"^Juniper Networks,?\s{1,4}Inc\.\s{1,4}([A-Za-z0-9][\w+-]{0,39})")
        },
        Platform {
            manufacturer: Some("Arista"),
            operating_system: Some("Arista EOS"),
            model: vec![Place::Group(2)],
            os_version: Some(Place::Group(1)),
            ..platform(
                r"Arista Networks EOS version\s{1,4}([^\s,]{1,40})(?:\s{1,4}running on an?\s{1,4}Arista Networks\s{1,4}([A-Za-z0-9][\w+-]{0,39}))?",
            )
        },
        Platform {
            manufacturer: Some("MikroTik"),
            operating_system: Some("RouterOS"),
            model: vec![Place::Group(1)],
            ..platform(r"^RouterOS\s{1,4}([A-Za-z0-9][\w+-]{0,39})")
        },
        hpe_switch("Aruba", "Aruba"),
        hpe_switch(r"HPE?|Hewlett[- ]Packard(?: Enterprise)?|ProCurve", "HPE"),
        Platform {
            manufacturer: Some("Huawei"),
            operating_system: Some("Huawei VRP"),
            // On a line of its own after the maker's name, else on the first line.
            model: vec![
                elsewhere(r"(?m:^HUAWEI\s{1,4}([A-Za-z0-9][\w+-]{1,40})[ \t]*$)", 1),
                elsewhere(r"^([A-Za-z]{1,6}\d[\w+-]{1,40})[ \t]*(?:\n|$)", 1),
            ],
            os_version: Some(elsewhere(HUAWEI_VERSION, 1)),
            build: Some((elsewhere(HUAWEI_VERSION, 2), "")),
            ..platform(r"(?i:Huawei Versatile Routing Platform)")
        },
        Platform {
            manufacturer: Some("Palo Alto Networks"),
            operating_system: Some("PAN-OS"),
            model: vec![Place::Group(1)],
            ..platform(r"^Palo Alto Networks\s{1,4}([A-Za-z0-9][\w+-]{0,39})")
        },
        Platform {
            manufacturer: Some("F5"),
            operating_system: Some("BIG-IP"),
            model: vec![Place::Group(1)],
            os_version: Some(elsewhere(
                r"BIG-IP software release\s{1,4}([^\s,]{1,40})",
                1,
            )),
            ..platform(r"^(BIG-IP\s{1,4}[\w-]{1,40})\s{0,4}:")
        },
        Platform {
            manufacturer: Some("Extreme Networks"),
            operating_system: Some("ExtremeXOS"),
            model: vec![Place::Group(1)],
            os_version: Some(Place::Group(2)),
            ..platform(
                r"(?i:ExtremeXOS(?:\s{0,4}\(([^)]{1,40})\))?\s{1,4}version\s{1,4}([^\s,]{1,40}))",
            )
        },
        Platform {
            manufacturer: Some("Dell"),
            operating_system: Some("Dell OS10"),
            model: vec![elsewhere(
                r"System Type:\s{0,4}([A-Za-z0-9][\w+-]{0,39})",
                1,
            )],
            os_version: Some(elsewhere(r"OS Version:\s{0,4}(\d[\w.-]{0,39})", 1)),
            ..platform(r"(?i:\bDell\b[^\n]{0,60}\bOS10\b)")
        },
        Platform {
            manufacturer: Some("Ubiquiti"),
            model: vec![Place::Group(1)],
            firmware_version: Some(Place::Group(2)),
            ..platform(
                r"^((?:EdgeSwitch|USW|US)\b[^,]{0,60}),\s{0,4}(\d[\d.]{1,30}),\s{0,4}Linux\b",
            )
        },
        Platform {
            manufacturer: Some("Ubiquiti"),
            model: vec![Place::Group(1)],
            firmware_version: Some(Place::Group(2)),
            ..platform(
                r"^((?:UAP|U6|U7|UK|UAL|UBB|UDM|UXG|UCG|UDR|E7)[\w+-]{0,30})\s{1,4}(\d{1,3}\.\d{1,3}\.\d{1,5}(?:\.\d{1,8})?)$",
            )
        },
        Platform {
            manufacturer: Some("Ubiquiti"),
            ..computer(r"^EdgeOS\s{1,4}v?(\d[^\s]{0,60})", "EdgeOS")
        },
        Platform {
            build: Some((Place::Group(2), "build ")),
            ..computer(
                r"^VMware ESXi\s{1,4}(\d[\d.]{0,20})(?:\s{1,4}build-(\d{1,12}))?",
                "VMware ESXi",
            )
        },
        computer(r"^pfSense\s{1,4}\S{1,253}\s{1,4}(\d[^\s]{0,40})", "pfSense"),
        computer(
            r"^OPNsense\s{1,4}\S{1,253}\s{1,4}(\d[^\s]{0,40})",
            "OPNsense",
        ),
        computer(r"^FreeBSD\s{1,4}\S{1,253}\s{1,4}(\d[^\s]{0,40})", "FreeBSD"),
        Platform {
            build: Some((Place::Group(2), "Build ")),
            ..computer(
                r"Software:\s{0,4}Windows(?:\s{1,4}(?:\d{4}|NT|XP|Server|Vista)){0,2}(?:\s{1,4}Version\s{1,4}([\d.]{1,20}))?(?:\s{0,4}\(Build\s{1,4}(\d{1,10}))?",
                "Windows",
            )
        },
        // With the host's name before the release, and without.
        computer(r"^Linux\s{1,4}\S{1,253}\s{1,4}(\d[^\s]{0,60})", "Linux"),
        computer(r"^Linux\s{1,4}(\d[^\s]{0,60})", "Linux"),
    ]
});

/// What a group holds, when it is a fact (`fact`).
fn fact(text: &str) -> Option<String> {
    let text = js::trim(text).trim_end_matches(['.', ',', ';', ':']);
    (!text.is_empty() && js::length(text) <= MAX_FACT_LENGTH).then(|| text.to_string())
}

impl Place {
    /// What `text` says here, `known_by` being the groups of the pattern it was known by.
    fn read(&self, text: &str, known_by: &[Option<&str>]) -> Option<String> {
        match self {
            Self::Group(group) => fact((*known_by.get(*group)?)?),
            Self::Elsewhere(pattern, group) => fact((*pattern.first_in(text)?.get(*group)?)?),
        }
    }
}

impl Platform {
    fn read(&self, text: &str) -> Option<SystemDescriptionFacts> {
        let known_by = self.shape.first_in(text)?;
        let read = |place: &Place| place.read(text, &known_by);
        let release = self.os_version.as_ref().and_then(read);
        let build = self
            .build
            .as_ref()
            .and_then(|(place, word)| Some(format!("{word}{}", read(place)?)));
        let model = self.model.iter().find_map(read);
        Some(SystemDescriptionFacts {
            manufacturer: self.manufacturer,
            operating_system: if self.manufacturer == Some(MERAKI) {
                model.as_deref().and_then(meraki_operating_system)
            } else {
                self.operating_system
            },
            model,
            os_version: match (release, build) {
                (Some(release), Some(build)) => Some(format!("{release} ({build})")),
                (release, build) => release.or(build),
            },
            firmware_version: self.firmware_version.as_ref().and_then(read),
        })
    }
}

/// `parseSystemDescription`: what `description` says, by the first shape it has.
pub(crate) fn parse_system_description(description: &str) -> SystemDescriptionFacts {
    let text = js::slice(description, MAX_DESCRIPTION_LENGTH).replace('\r', "");
    let text = js::trim(&text);
    PLATFORMS
        .iter()
        .find_map(|platform| platform.read(text))
        .unwrap_or_default()
}

/// The firmware a Meraki model runs, by its product line (`getMerakiOperatingSystem`).
pub(crate) fn meraki_operating_system(model: &str) -> Option<&'static str> {
    let model = js::trim(model);
    let letters = model
        .bytes()
        .take(4)
        .take_while(u8::is_ascii_alphabetic)
        .count();
    Some(match model.get(..letters)?.to_ascii_uppercase().as_str() {
        "MX" | "Z" => "Meraki MX firmware",
        "MS" => "Meraki MS firmware",
        "MR" | "CW" => "Meraki MR firmware",
        "MG" => "Meraki MG firmware",
        "MV" => "Meraki MV firmware",
        _ => return None,
    })
}

/// The release in a firmware's name as Meraki's dashboard writes it, `wired-18-211-2` for
/// 18.211.2 (`getMerakiFirmwareRelease`).
pub(crate) fn meraki_firmware_release(firmware: &str) -> Option<String> {
    static NAMED_RELEASE: LazyLock<JsPattern> = LazyLock::new(|| {
        JsPattern::new(r"^[a-z]{1,24}(?:-[a-z]{1,24}){0,3}-(\d{1,4}(?:-\d{1,4}){0,5})$")
    });
    let release = (*NAMED_RELEASE.first_in(js::trim(firmware))?.get(1)?)?;
    Some(release.replace('-', "."))
}

#[cfg(test)]
mod tests;

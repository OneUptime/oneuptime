//! Ubiquiti UniFi Network (`Vendors/UniFi.ts`).
//!
//! A UniFi console sends its events in CEF: the event's name is the CEF name (`WiFi Client
//! Connected`, `Device Offline`), and its fields are the extension's `UNIFI...` pairs. An event
//! about one of the console's devices names that device, not the console, so the identity it
//! gives is the device's. The parser adds no attributes of its own: the CEF reader stores the
//! pairs as `cef.*`.

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::cef::ParsedCef;
use crate::syslog::vendor::{
    rule, FieldCondition as F, SyslogDeviceIdentity, SyslogEventRule, SyslogParseContext,
    SyslogParserId, SyslogVendorExtraction, SyslogVendorParser,
};
use crate::text::js_trim;

fn extension<'c>(cef: &'c ParsedCef, key: &str) -> Option<&'c str> {
    cef.extensions
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

fn first_value(cef: &ParsedCef, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| extension(cef, key))
        .map(js_trim)
        .find(|value| !value.is_empty())
        .map(str::to_string)
}

// The device an event is about, by the console's own keys for it.
fn read_device(cef: &ParsedCef) -> SyslogDeviceIdentity {
    let mut identity = SyslogDeviceIdentity {
        mac_address: first_value(
            cef,
            &[
                "UNIFIdeviceMac",
                "UNIFIconnectedToDeviceMac",
                "UNIFIlastConnectedToDeviceMac",
            ],
        ),
        hostname: first_value(
            cef,
            &[
                "UNIFIdeviceName",
                "UNIFIconnectedToDeviceName",
                "UNIFIlastConnectedToDeviceName",
            ],
        ),
        ip_address: first_value(
            cef,
            &[
                "UNIFIdeviceIp",
                "UNIFIconnectedToDeviceIp",
                "UNIFIlastConnectedToDeviceIp",
            ],
        ),
        ..SyslogDeviceIdentity::default()
    };
    // The console is telling about one of its devices, not about itself.
    identity.managed_device = identity.mac_address.is_some()
        || identity.hostname.is_some()
        || identity.ip_address.is_some();
    identity
}

fn detect(context: &SyslogParseContext<'_>) -> bool {
    context
        .cef
        .as_ref()
        .is_some_and(|cef| cef.device_vendor.to_lowercase() == "ubiquiti")
}

fn extract(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let Some(cef) = &context.cef else {
        return SyslogVendorExtraction::default();
    };
    // The event's name, then its pairs (`{ name, ...extensions }`: a pair called name replaces
    // it where it stands).
    let mut fields = vec![("name".to_string(), cef.name.clone())];
    for (key, value) in &cef.extensions {
        match fields.iter_mut().find(|(name, _)| name == key) {
            Some(field) => field.1 = value.clone(),
            None => fields.push((key.clone(), value.clone())),
        }
    }
    let text = extension(cef, "msg")
        .filter(|msg| !msg.is_empty())
        .unwrap_or(&cef.name)
        .to_string();
    SyslogVendorExtraction {
        fields,
        text,
        identity: Some(read_device(cef)),
        ..SyslogVendorExtraction::default()
    }
}

const ADMIN: &[&str] = &["@UNIFIadmin", "@suser"];
const WIFI_CLIENT: &[(A, &[&str])] = &[
    (A::ClientMac, &["@UNIFIclientMac"]),
    (A::WifiSsid, &["@UNIFIwifiName"]),
];

/// Which events are which network events, in Node's order: the first that matches wins.
pub const RULES: &[SyslogEventRule] = &[
    // System > Devices.
    rule(
        T::DeviceOffline,
        &[("name", F::Is("Device Offline"))],
        None,
        &[],
    ),
    // Internet > Outage & Failover.
    rule(
        T::WanFailover,
        &[("name", F::Is("WAN Failover"))],
        None,
        &[(
            A::GatewayName,
            &["@UNIFIfailoverWanName", "@UNIFIfailoverWanIsp"],
        )],
    ),
    // System > Admin Activity.
    rule(
        T::AuthLoginSuccess,
        &[("name", F::Is("Admin Accessed UniFi Network"))],
        None,
        &[
            (A::UserName, ADMIN),
            (A::ClientAddress, &["@src"]),
            (A::ProtocolName, &["@UNIFIaccessMethod"]),
        ],
    ),
    rule(
        T::DeviceConfigChange,
        &[("name", F::Is("Admin Made Config Changes"))],
        None,
        &[(A::UserName, ADMIN), (A::ClientAddress, &["@src"])],
    ),
    // Monitoring > WiFi.
    rule(
        T::WirelessClientConnected,
        &[("name", F::Is("WiFi Client Connected"))],
        None,
        WIFI_CLIENT,
    ),
    rule(
        T::WirelessClientDisconnected,
        &[("name", F::Is("WiFi Client Disconnected"))],
        None,
        WIFI_CLIENT,
    ),
    // Power > PoE.
    rule(
        T::PoeFault,
        &[(
            "name",
            F::OneOf(&[
                "Insufficient PoE Output",
                "PoE Availability Exceeded",
                "AP Underpowered",
            ]),
        )],
        None,
        &[(A::InterfaceName, &["@UNIFIdevicePort"])],
    ),
];

/// UniFi Network's parser.
pub const PARSER: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::UbiquitiUniFi,
    vendor: "Ubiquiti",
    product: "UniFi Network",
    format: "CEF",
    attribute_prefix: "",
    vendor_keywords: &["ubiquiti", "unifi"],
    detect,
    detect_for_known_vendor: None,
    extract,
    rules: RULES,
};

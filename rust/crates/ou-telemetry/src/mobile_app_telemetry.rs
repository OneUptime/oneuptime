//! The install a mobile app's telemetry happened on (#9716, #9924): Node's
//! `Types/Rum/MobileAppTelemetry.ts`, the part ingest writes and the reads that count installs.
//!
//! OpenTelemetry Android 1.1 and later set `app.installation.id` on the resource, a UUID kept for
//! as long as the app stays installed; opentelemetry-swift sets `device.id`, the device's
//! identifierForVendor, read as the install where no `app.installation.id` is set. A row keeps
//! them as its resource's, `resource.`-prefixed, and every count of installs reads them so
//! (`STORED_APP_INSTALL_SQL`).

use std::collections::BTreeMap;

/// The install, as a span, log or exception row keeps it (`STORED_APP_INSTALLATION_ID_ATTRIBUTE`).
pub const STORED_APP_INSTALLATION_ID_ATTRIBUTE: &str = "resource.app.installation.id";

/// The device, as a row keeps it, read as the install where no `app.installation.id` is set
/// (`STORED_DEVICE_ID_ATTRIBUTE`).
pub const STORED_DEVICE_ID_ATTRIBUTE: &str = "resource.device.id";

/// The stored attributes an install is read from, the first with a value winning
/// (`STORED_APP_INSTALL_ATTRIBUTES`).
pub const STORED_APP_INSTALL_ATTRIBUTES: [&str; 2] = [
    STORED_APP_INSTALLATION_ID_ATTRIBUTE,
    STORED_DEVICE_ID_ATTRIBUTE,
];

/// A row's install, as ClickHouse reads it from a span's, log's or exception's attributes: its
/// `app.installation.id`, else its `device.id`, `''` for none (Node's `STORED_APP_INSTALL_SQL`).
/// Constant keys, so it is written into statements as it is.
pub const STORED_APP_INSTALL_SQL: &str = "if(attributes['resource.app.installation.id'] != '', \
     attributes['resource.app.installation.id'], attributes['resource.device.id'])";

/// The install a row's stored attributes name: its `app.installation.id`, else its `device.id`,
/// verbatim, or `""` when it names neither (Node's `readStoredAppInstall`).
pub fn read_stored_app_install(attributes: &BTreeMap<String, String>) -> &str {
    STORED_APP_INSTALL_ATTRIBUTES
        .iter()
        .filter_map(|key| attributes.get(*key))
        .find(|value| !value.is_empty())
        .map_or("", String::as_str)
}

/// Adds to an exception row's attributes the install its span or log names - its
/// `app.installation.id` and its `device.id`, each that `from` names and the row's own do not:
/// an exception row keeps none of its span's or log's resource attributes otherwise (Node's
/// `withAppInstallationId`).
pub fn with_app_installation_id(
    attributes: &mut BTreeMap<String, String>,
    from: &BTreeMap<String, String>,
) {
    for key in STORED_APP_INSTALL_ATTRIBUTES {
        let Some(value) = from.get(key).filter(|value| !value.is_empty()) else {
            continue;
        };
        if attributes.get(key).is_some_and(|own| !own.is_empty()) {
            continue;
        }
        attributes.insert(key.to_string(), value.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn the_install_is_the_installation_id_else_the_device() {
        assert_eq!(
            read_stored_app_install(&map(&[
                ("resource.app.installation.id", "install-1"),
                ("resource.device.id", "device-1"),
            ])),
            "install-1"
        );
        assert_eq!(
            read_stored_app_install(&map(&[
                ("resource.app.installation.id", ""),
                ("resource.device.id", "device-1"),
            ])),
            "device-1"
        );
        // One the record sets itself, not its resource, is not an install.
        assert_eq!(
            read_stored_app_install(&map(&[("app.installation.id", "install-1")])),
            ""
        );
    }

    #[test]
    fn clickhouse_reads_the_install_from_the_keys_ingest_writes_it_under() {
        // Node's template, `if(attributes['${STORED_APP_INSTALLATION_ID_ATTRIBUTE}'] != '',
        // attributes['${STORED_APP_INSTALLATION_ID_ATTRIBUTE}'],
        // attributes['${STORED_DEVICE_ID_ATTRIBUTE}'])`, filled in.
        assert_eq!(
            STORED_APP_INSTALL_SQL,
            format!(
                "if(attributes['{STORED_APP_INSTALLATION_ID_ATTRIBUTE}'] != '', \
                 attributes['{STORED_APP_INSTALLATION_ID_ATTRIBUTE}'], \
                 attributes['{STORED_DEVICE_ID_ATTRIBUTE}'])"
            )
        );
    }

    #[test]
    fn a_row_gains_each_install_attribute_it_lacks() {
        let from = map(&[
            ("resource.app.installation.id", "install-1"),
            ("resource.device.id", "device-1"),
            ("resource.service.name", "MyApp"),
        ]);
        let mut attributes = map(&[("exception.source", "log"), ("resource.device.id", "")]);
        with_app_installation_id(&mut attributes, &from);
        assert_eq!(
            attributes,
            map(&[
                ("exception.source", "log"),
                ("resource.app.installation.id", "install-1"),
                ("resource.device.id", "device-1"),
            ])
        );

        // Its own are kept, and none is added from a record that names none.
        let mut own = map(&[("resource.device.id", "own-device")]);
        with_app_installation_id(&mut own, &from);
        assert_eq!(
            own.get("resource.device.id").map(String::as_str),
            Some("own-device")
        );
        let mut none = map(&[("exception.source", "log")]);
        with_app_installation_id(&mut none, &map(&[("resource.device.id", "")]));
        assert_eq!(none, map(&[("exception.source", "log")]));
    }
}

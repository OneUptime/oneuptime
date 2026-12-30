//! What a person changes about a network device: its MAC address, its address, and what is
//! collected of it.

use super::*;
use chrono::Utc;
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::network_mac_learning::{learn_from_bindings, Reader};

/// A member of the network's project, who is no administrator of the instance.
fn member(network: &Network) -> TestResult<InteractionProps> {
    let project = network.project.to_string();
    let user = network.owner.user_id.clone().ok_or("the network's user")?;
    let mut member = InteractionProps::for_user(user, Some(project.clone()));
    member.current_plan = Some(PlanType::Enterprise);
    member.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project.clone()],
        global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
    });
    let access = UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ProjectMember")],
        is_sso_sign_in_awaited: false,
    };
    member.user_tenant_access_permission.insert(project, access);
    Ok(member)
}

/// The MAC address, the discovered details and the maker of a device.
async fn known(network: &Network, device: Uuid) -> TestResult<(Option<String>, Value, Value)> {
    let sql = r#"SELECT "macAddress", COALESCE("discoveredDetails", 'null'), to_jsonb("manufacturer")
                 FROM "NetworkDevice" WHERE "_id" = $1"#;
    let known: (Option<String>, Value, Option<Value>) = sqlx::query_as(sql)
        .bind(device)
        .fetch_one(network.pool())
        .await?;
    Ok((known.0, known.1, known.2.unwrap_or_default()))
}

/// Issue #17609: the next walk of a router put its own answer in the place of a MAC address that
/// somebody had typed. Whether it was typed is written beside what the person writes, who may not
/// write that.
#[test]
fn a_typed_mac_address_stays_until_it_is_cleared() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(mut network) = Network::open().await? else {
            return Ok(());
        };
        network.owner = member(&network)?;
        let device = network.device("10.0.0.20", json!({})).await?;
        let router = Reader::NetworkDevice {
            id: Uuid::new_v4(),
            name: "Router".to_string(),
        };
        let says = |mac: &str| [(mac.to_string(), "10.0.0.20".to_string())];
        let of_router = "aa:bb:cc:dd:ee:01";
        for (typed, told, kept) in [
            (None, of_router, of_router),
            // The router corrects itself.
            (None, "aa:bb:cc:dd:ee:07", "aa:bb:cc:dd:ee:07"),
            (Some("AA-BB-CC-DD-EE-02"), of_router, "aa:bb:cc:dd:ee:02"),
            (Some(" "), of_router, of_router),
        ] {
            if let Some(typed) = typed {
                let mac = json!({ "macAddress": typed });
                network.update("NetworkDevice", &[device], mac).await?;
            }
            let (pool, project, now) = (network.pool(), network.project, Utc::now());
            learn_from_bindings(pool, project, None, &says(told), &router, now).await?;
            let (mac, ..) = known(&network, device).await?;
            assert_eq!(mac.as_deref(), Some(kept), "after {typed:?}");
        }
        Ok(())
    })
}

/// What discovery read of a device was read at its address.
#[test]
fn a_device_at_another_address_is_another_machine() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let read = json!({ "vendor": {
            "value": "Cisco", "method": "snmp", "readAt": "2026-12-01T00:00:00.000Z",
            "readBy": { "type": "networkDiscoveryScan", "id": Uuid::new_v4() },
        } });
        let mut devices = Vec::new();
        for name in ["core-01.example.com", "core-02.example.com"] {
            let device = network.device(name, json!({})).await?;
            sqlx::query(
                r#"UPDATE "NetworkDevice" SET "discoveredDetails" = $2, "manufacturer" = 'Cisco'
                   WHERE "_id" = $1"#,
            )
            .bind(device)
            .bind(&read)
            .execute(network.pool())
            .await?;
            devices.push(device);
        }
        let details = |of: &Value| of["vendor"]["value"].clone();
        // The same address in other letters.
        let address = json!({ "hostname": " CORE-01.example.com" });
        network
            .update("NetworkDevice", &devices[..1], address)
            .await?;
        let (_, kept, maker) = known(&network, devices[0]).await?;
        assert_eq!((details(&kept), maker), (json!("Cisco"), json!("Cisco")));

        let address = json!({ "hostname": "core-01.example.com" });
        network.update("NetworkDevice", &devices, address).await?;
        let (_, kept, maker) = known(&network, devices[0]).await?;
        assert_eq!((details(&kept), maker), (json!("Cisco"), json!("Cisco")));
        let (_, kept, maker) = known(&network, devices[1]).await?;
        assert_eq!((kept, maker), (Value::Null, Value::Null));
        Ok(())
    })
}

/// A template takes the room that the OIDs of a device had.
#[test]
fn a_template_is_linked_to_devices_whose_own_oids_fit_beside_it() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let oids = |count: usize| -> Vec<Value> {
            let oid = |last| json!({ "oid": format!("1.3.6.1.4.1.8072.{last}") });
            (1..=count).map(oid).collect()
        };
        let template = json!({ "name": "Switches", "oids": oids(1) });
        let template = network.create("NetworkDeviceOidTemplate", template).await?;
        let with = |count: usize| json!({ "snmpOids": oids(count) });
        let few = network.device("10.0.0.21", with(50)).await?;
        let many = network.device("10.0.0.22", with(51)).await?;
        let refusal = |written: TestResult| match written {
            Ok(()) => String::new(),
            Err(refused) => refused.to_string(),
        };

        let link = json!({ "oidTemplateId": template });
        let written = network
            .update("NetworkDevice", &[few, many], link.clone())
            .await;
        assert_eq!(
            refusal(written),
            "This device has 51 device-specific Health OIDs, and a device linked to an OID Collection Template may keep at most 50 of its own. Remove 1 of them - or move them onto the template - before linking it."
        );
        network.update("NetworkDevice", &[few], link).await?;

        let limit = |count, max| {
            format!("Device-Specific Health OIDs: {count} OIDs is more than the limit of {max}. Remove some, or move them to another template.")
        };
        let written = network.update("NetworkDevice", &[few], with(51)).await;
        assert_eq!(refusal(written), limit(51, 50));
        network.update("NetworkDevice", &[many], with(200)).await?;
        let written = network.update("NetworkDevice", &[many], with(201)).await;
        assert_eq!(refusal(written), limit(201, 200));
        Ok(())
    })
}

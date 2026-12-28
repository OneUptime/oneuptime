use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What Node's `AwsInventoryCatalog.ts` made of Cloud Control listings (at `9d77202ce4e`, by a
/// script run against it): each sample of every type as an item, and the Region's items once
/// the load balancers' and NAT gateways' edges were drawn.
const NODE: &str = include_str!("../fixtures/node_aws_inventory.json");

fn listed_of(value: &Value) -> ListedResource {
    ListedResource {
        identifier: value["identifier"].as_str().unwrap_or_default().to_string(),
        properties: value["properties"].clone(),
    }
}

fn item_json(item: &InventoryItem) -> Value {
    json!({
        "resource": {
            "provider": item.resource.provider,
            "resourceType": item.resource.resource_type,
            "name": item.resource.name,
            "providerResourceId": item.resource.provider_resource_id,
            "accountId": item.resource.account_id,
            "region": item.resource.region,
            "resourceGroup": item.resource.resource_group,
            "identifier": item.resource.identifier(),
        },
        "displayName": item.display_name,
        "tags": item.tags,
        "properties": item.properties,
        "relationships": item.relationships.iter().map(Relationship::to_json).collect::<Vec<_>>(),
        "endpoints": item.endpoints,
        "fingerprint": item.fingerprint(),
    })
}

#[test]
fn every_listed_resource_becomes_the_item_node_made_of_it() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    let account_id = node["accountId"].as_str().unwrap_or_default().to_string();
    let region = node["region"].as_str().unwrap_or_default().to_string();
    let cases = node["cases"].as_array().ok_or("no cases")?;
    assert_eq!(AWS_INVENTORY_TYPES.len(), 36);
    for case in cases {
        let type_name = case["type"].as_str().unwrap_or_default();
        let candidate = inventory_type(type_name).ok_or(type_name.to_string())?;
        let context = AwsContext {
            account_id: account_id.clone(),
            region: candidate
                .metrics_region
                .map_or_else(|| region.clone(), str::to_string),
        };
        let made = build_item(candidate, &listed_of(&case["listed"]), &context);
        assert_eq!(
            made.as_ref().map_or(Value::Null, item_json),
            case["item"],
            "{type_name}"
        );
    }
    Ok(())
}

#[test]
fn the_regions_edges_are_drawn_as_node_drew_them() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    let context = AwsContext {
        account_id: node["accountId"].as_str().unwrap_or_default().to_string(),
        region: node["region"].as_str().unwrap_or_default().to_string(),
    };
    let mut items = Vec::new();
    let mut sources: Vec<ListedResource> = Vec::new();
    let mut elastic_ips = Vec::new();
    for case in node["cases"].as_array().ok_or("no cases")? {
        let type_name = case["type"].as_str().unwrap_or_default();
        let candidate = inventory_type(type_name).ok_or(type_name.to_string())?;
        let listed = listed_of(&case["listed"]);
        if type_name == ELASTIC_IP {
            elastic_ips.push(listed.clone());
        }
        if candidate.lister.is_some() || candidate.metrics_region.is_some() {
            continue;
        }
        if let Some(item) = build_item(candidate, &listed, &context) {
            items.push(item);
            sources.push(listed);
        }
    }
    let target_groups = vec![ListedResource {
        identifier: "arn:aws:elasticloadbalancing:eu-west-1:123456789012:targetgroup/web/abc"
            .to_string(),
        properties: json!({
            "TargetType": "instance",
            "LoadBalancerArns": ["arn:aws:elasticloadbalancing:eu-west-1:123456789012:loadbalancer/app/web/50dc6c495c0c9188"],
            "Targets": [{ "Id": "i-0abc" }, { "Id": "arn:aws:lambda:eu-west-1:123456789012:function:resize" }],
        }),
    }];
    let listed: Vec<Option<&ListedResource>> = sources.iter().map(Some).collect();
    add_load_balancer_edges(&mut items, &listed, &target_groups, &context);
    add_nat_gateway_addresses(&mut items, &listed, &elastic_ips, None);
    let edged: Vec<Value> = items
        .iter()
        .map(|item| {
            json!({
                "providerResourceId": item.resource.provider_resource_id,
                "relationships": item.relationships.iter().map(Relationship::to_json).collect::<Vec<_>>(),
                "endpoints": item.endpoints,
                "properties": item.properties,
            })
        })
        .collect();
    assert_eq!(Value::Array(edged), node["edged"]);
    assert_eq!(
        json!(security_group_rules(
            node["cases"]
                .as_array()
                .and_then(|cases| cases.iter().find(|case| case["type"] == SECURITY_GROUP))
                .and_then(|case| case["listed"]["properties"].get("SecurityGroupIngress")),
            "from"
        )),
        node["securityGroupRules"]
    );
    Ok(())
}

#[test]
fn a_load_balancers_interfaces_and_what_it_passes_on_are_kept_as_node_kept_them() -> TestResult {
    let node: Value =
        serde_json::from_str(include_str!("../fixtures/node_aws_service_listings.json"))?;
    let context = AwsContext {
        account_id: "123456789012".to_string(),
        region: "eu-west-1".to_string(),
    };
    let mut items = Vec::new();
    let mut sources = Vec::new();
    for entry in node["lbs"].as_array().ok_or("no load balancers")? {
        let candidate =
            inventory_type(entry["type"].as_str().unwrap_or_default()).ok_or("no type")?;
        let listed = listed_of(&entry["listed"]);
        items.push(build_item(candidate, &listed, &context).ok_or("no item")?);
        sources.push(listed);
    }
    let interfaces = super::super::aws_service_listings::InterfaceListing {
        interfaces: node["interfaceListing"]["interfaces"]
            .as_array()
            .into_iter()
            .flatten()
            .map(
                |interface| super::super::aws_service_listings::LoadBalancerInterface {
                    load_balancer: interface["loadBalancer"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    subnet_id: interface["subnetId"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    addresses: interface["addresses"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect(),
                },
            )
            .collect(),
        is_read: true,
    };
    let groups: Vec<ListedResource> = node["groupsListed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(listed_of)
        .collect();
    let subnets: Vec<ListedResource> = node["subnets"]
        .as_array()
        .into_iter()
        .flatten()
        .map(listed_of)
        .collect();
    let listed: Vec<Option<&ListedResource>> = sources.iter().map(Some).collect();
    add_load_balancer_interface_facts(&mut items, &listed, &interfaces);
    add_pass_on_load_balancer_facts(&mut items, &listed, &groups, true, &subnets);
    let facts: Vec<Value> = items
        .iter()
        .map(|item| json!({ "providerResourceId": item.resource.provider_resource_id, "properties": item.properties }))
        .collect();
    assert_eq!(Value::Array(facts), node["facts"]);
    Ok(())
}

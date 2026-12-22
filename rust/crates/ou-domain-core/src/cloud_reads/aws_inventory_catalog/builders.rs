use super::*;

/// A type by its CloudFormation name (`getAwsInventoryType`).
pub fn inventory_type(type_name: &str) -> Option<&'static AwsType> {
    AWS_INVENTORY_TYPES
        .iter()
        .find(|candidate| candidate.type_name == type_name)
}

/// Whether a type is listed only for the edges it gives others.
pub fn is_plumbing(type_name: &str) -> bool {
    inventory_type(type_name).is_some_and(|candidate| candidate.is_plumbing)
}

/// The identity of a listed resource (`getAwsInventoryIdentity`): the one its metrics would
/// give it, through the ingest's resolver; or, for a type with no metrics, one of the same shape
/// from its id. None when what was listed names no resource.
pub fn identity_of(
    candidate: &AwsType,
    listed: &ListedResource,
    context: &AwsContext,
) -> Option<MonitoredResource> {
    if let Some((namespace, dimensions)) = candidate.metrics {
        let dimensions = dimensions(listed, context)?;
        let namespace = namespace(listed);
        let mut attributes: BTreeMap<String, String> = BTreeMap::new();
        attributes.insert("Namespace".to_string(), namespace.to_string());
        attributes.insert(
            "resource.cloud.account.id".to_string(),
            context.account_id.clone(),
        );
        attributes.insert("resource.cloud.region".to_string(), context.region.clone());
        for (name, value) in dimensions {
            attributes.insert(format!("Dimensions.{name}"), value);
        }
        let resolved =
            MonitoredResource::of(&format!("amazonaws.com/{namespace}/Inventory"), &attributes)?;
        // A rule of another type answering (EC2's group aggregate) is not this resource.
        return (resolved.resource_type == candidate.type_name).then_some(resolved);
    }
    let inventory_id = candidate.inventory_id?;
    let id = match inventory_id.id {
        Some(id) => id(listed),
        None => listed.identifier.clone(),
    };
    let id = trim_js(&id).to_string();
    if id.is_empty() {
        return None;
    }
    let pair = format!("{}={id}", inventory_id.dimension);
    Some(MonitoredResource::listed(
        "aws",
        candidate.type_name,
        &id,
        &(inventory_id.arn)(&id, context),
        &context.account_id,
        &context.region,
        &[
            "aws",
            context.account_id.as_str(),
            context.region.as_str(),
            candidate.type_name,
            pair.as_str(),
        ]
        .join("|"),
        Map::new(),
    ))
}

/// One listed resource as an inventory item (`buildAwsInventoryItem`), or none when it names no
/// resource. Its name is its Name tag, else its type's own name for it.
pub fn build_item(
    candidate: &AwsType,
    listed: &ListedResource,
    context: &AwsContext,
) -> Option<InventoryItem> {
    if candidate.is_plumbing {
        return None;
    }
    let resource = identity_of(candidate, listed, context)?;
    let tags = normalize_tags(listed.properties.get("Tags"));
    let display_name = tags
        .get("Name")
        .filter(|name| !name.is_empty())
        .cloned()
        .or_else(|| {
            candidate
                .name
                .map(|name| trim_js(&name(listed)).to_string())
        })
        .filter(|name| !name.is_empty());
    let mut source = listed.properties.clone();
    if let (Some(derived), Value::Object(fields)) = (candidate.derived, &mut source) {
        fields.extend(derived(listed));
    }
    Some(InventoryItem {
        resource,
        display_name,
        tags,
        properties: pick_properties(&source, candidate.properties),
        relationships: bound_relationships(
            &candidate
                .relationships
                .map(|relationships| relationships(listed, context))
                .unwrap_or_default(),
        ),
        endpoints: normalize_endpoints(
            candidate
                .endpoints
                .map(|endpoints| endpoints(listed, context))
                .unwrap_or_default()
                .iter()
                .map(Some),
        ),
    })
}

pub(super) fn add_relationships(item: &mut InventoryItem, more: Vec<Relationship>) {
    let mut all = std::mem::take(&mut item.relationships);
    all.extend(more);
    item.relationships = bound_relationships(&all);
}

/// A NAT gateway's public addresses (`addAwsNatGatewayAddresses`): the Elastic IPs its
/// allocations name, or - when Elastic IPs could not be listed - DescribeNatGateways'. Kept as
/// its endpoints and its PublicIps so the blocklist refuses to block one.
pub fn add_nat_gateway_addresses(
    items: &mut [InventoryItem],
    listed: &[Option<&ListedResource>],
    elastic_ips: &[ListedResource],
    public_ips_by_nat_gateway: Option<&HashMap<String, Vec<String>>>,
) {
    let address_by_allocation: HashMap<String, String> = elastic_ips
        .iter()
        .filter_map(|elastic_ip| {
            let allocation = elastic_ip_allocation_id(elastic_ip);
            let address = elastic_ip_address(elastic_ip);
            (!allocation.is_empty() && !address.is_empty()).then_some((allocation, address))
        })
        .collect();
    let has_fallback = public_ips_by_nat_gateway.is_some_and(|ips| !ips.is_empty());
    if address_by_allocation.is_empty() && !has_fallback {
        return;
    }
    for (index, item) in items.iter_mut().enumerate() {
        let Some(resource) = listed.get(index).copied().flatten() else {
            continue;
        };
        if item.resource.resource_type != NAT_GATEWAY {
            continue;
        }
        let mut addresses: Vec<String> = Vec::new();
        for address in nat_gateway_allocation_ids(&resource.properties)
            .iter()
            .filter_map(|allocation| address_by_allocation.get(allocation))
        {
            if !addresses.contains(address) {
                addresses.push(address.clone());
            }
        }
        let nat_gateway_id = Some(text_at(&resource.properties, "NatGatewayId"))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| resource.identifier.clone());
        for address in public_ips_by_nat_gateway
            .and_then(|ips| ips.get(&nat_gateway_id))
            .into_iter()
            .flatten()
        {
            if !addresses.contains(address) {
                addresses.push(address.clone());
            }
        }
        if addresses.is_empty() {
            continue;
        }
        let mut endpoints: Vec<Value> = item
            .endpoints
            .iter()
            .map(|host| Value::from(host.as_str()))
            .collect();
        endpoints.extend(
            addresses
                .iter()
                .map(|address| Value::from(address.as_str())),
        );
        item.endpoints = normalize_endpoints(endpoints.iter().map(Some));
        item.properties
            .insert("PublicIps".to_string(), json!(addresses));
    }
}

/// What a load balancer sends to, from its target groups (`addAwsLoadBalancerEdges`): a target
/// group names its load balancers and, for instance and Lambda targets, the targets; an ECS
/// service and an Auto Scaling group name the target groups they are registered in. The edges
/// are written on the load balancer.
pub fn add_load_balancer_edges(
    items: &mut [InventoryItem],
    listed: &[Option<&ListedResource>],
    target_groups: &[ListedResource],
    context: &AwsContext,
) {
    let mut load_balancers_by_group: HashMap<String, Vec<String>> = HashMap::new();
    let mut targets_by_group: Vec<(String, Vec<String>)> = Vec::new();
    for group in target_groups {
        let arn = Some(text_at(&group.properties, "TargetGroupArn"))
            .filter(|arn| !arn.is_empty())
            .unwrap_or_else(|| group.identifier.clone())
            .to_lowercase();
        load_balancers_by_group
            .insert(arn.clone(), texts_at(&group.properties, "LoadBalancerArns"));
        let target_type = text_at(&group.properties, "TargetType").to_lowercase();
        if let Some(Value::Array(targets)) = group.properties.get("Targets") {
            if target_type == "instance" || target_type == "lambda" {
                let ids: Vec<String> = targets
                    .iter()
                    .map(|target| {
                        if target.is_object() {
                            text_at(target, "Id")
                        } else {
                            String::new()
                        }
                    })
                    .filter(|id| !id.is_empty())
                    .map(|id| {
                        if id.starts_with("arn:") {
                            id
                        } else {
                            arn_of(context, "ec2", &format!("instance/{id}"))
                        }
                    })
                    .collect();
                match targets_by_group.iter_mut().find(|(known, _)| *known == arn) {
                    Some((_, known)) => *known = ids,
                    None => targets_by_group.push((arn, ids)),
                }
            }
        }
    }
    let load_balancers: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.resource.resource_type == ELBV2_LOAD_BALANCER)
        .map(|(index, item)| (item.resource.provider_resource_id.to_lowercase(), index))
        .collect();
    let mut edges: Vec<(usize, String)> = Vec::new();
    let mut add_edge = |load_balancer_arn: &str, target: &str| {
        if let Some(index) = load_balancers.get(&load_balancer_arn.to_lowercase()) {
            if !target.is_empty() {
                edges.push((*index, target.to_string()));
            }
        }
    };
    // Instance and Lambda targets.
    for (group, targets) in &targets_by_group {
        for load_balancer in load_balancers_by_group.get(group).into_iter().flatten() {
            for target in targets {
                add_edge(load_balancer, target);
            }
        }
    }
    // ECS services and Auto Scaling groups registered in a target group.
    for (index, item) in items.iter().enumerate() {
        let Some(resource) = listed.get(index).copied().flatten() else {
            continue;
        };
        let groups: Vec<String> = match item.resource.resource_type.as_str() {
            "AWS::ECS::Service" => match resource.properties.get("LoadBalancers") {
                Some(Value::Array(entries)) => entries
                    .iter()
                    .map(|entry| {
                        if entry.is_object() {
                            text_at(entry, "TargetGroupArn")
                        } else {
                            String::new()
                        }
                    })
                    .collect(),
                _ => Vec::new(),
            },
            "AWS::AutoScaling::AutoScalingGroup" => {
                texts_at(&resource.properties, "TargetGroupARNs")
            }
            _ => Vec::new(),
        };
        for group in groups {
            for load_balancer in load_balancers_by_group
                .get(&group.to_lowercase())
                .into_iter()
                .flatten()
            {
                add_edge(load_balancer, &item.resource.provider_resource_id);
            }
        }
    }
    for (index, target) in edges {
        add_relationships(
            &mut items[index],
            vec![Relationship::new(RelationshipKind::RoutesTo, target, None)],
        );
    }
}

/// The interfaces' facts on a load balancer (`AWS_LOAD_BALANCER_INTERFACE_PROPERTIES`).
pub const INTERFACE_ADDRESSES: &str = "InterfaceAddresses";
pub const INTERFACE_SUBNETS: &str = "InterfaceSubnets";
pub const INTERFACES_READ: &str = "InterfacesRead";
/// What a Network or Classic Load Balancer passes on (`AWS_PASS_ON_PROPERTIES`).
pub const CLIENT_IP_PRESERVATION: &str = "ClientIpPreservation";
pub const TARGET_GROUPS_WITHOUT_CLIENT_IP: &str = "TargetGroupsWithoutClientIp";
pub const SUBNET_CIDR_BLOCKS: &str = "SubnetCidrBlocks";
pub const UNREAD_SUBNETS: &str = "UnreadSubnets";

/// Whether a listed target group keeps the client's own address on the connection
/// (`doesAwsTargetGroupKeepClientIp`): always for one that cannot drop it; for a TCP or TLS one,
/// what `preserve_client_ip.enabled` says, else its default (instances keep it); none when its
/// attributes were not read.
pub fn target_group_keeps_client_ip(group: &ListedResource) -> Option<bool> {
    if !super::super::aws_service_listings::can_target_group_drop_client_ip(group) {
        return Some(true);
    }
    let Some(Value::Array(attributes)) = group.properties.get("TargetGroupAttributes") else {
        return None;
    };
    for attribute in attributes.iter().filter(|attribute| attribute.is_object()) {
        if text_at(attribute, "Key")
            == super::super::aws_service_listings::PRESERVE_CLIENT_IP_ATTRIBUTE
        {
            return Some(text_at(attribute, "Value").to_lowercase() == "true");
        }
    }
    let target_type = text_at(&group.properties, "TargetType").to_lowercase();
    Some(target_type.is_empty() || target_type == "instance")
}

/// A target group's name: its own, else what its ARN names (`targetGroupName`).
pub(super) fn target_group_name(group: &ListedResource) -> String {
    let name = Some(text_at(&group.properties, "TargetGroupName"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| text_at(&group.properties, "Name"));
    if !name.is_empty() {
        return name;
    }
    let arn = Some(text_at(&group.properties, "TargetGroupArn"))
        .filter(|arn| !arn.is_empty())
        .unwrap_or_else(|| group.identifier.clone());
    let parts: Vec<&str> = arn.split('/').collect();
    if parts.len() >= 3 {
        parts[parts.len() - 2].to_string()
    } else {
        arn
    }
}

/// The interfaces a load balancer reaches its targets from, kept on it for Security Events
/// (`addAwsLoadBalancerInterfaceFacts`): their addresses, their subnets, and whether the
/// listing was whole.
pub fn add_load_balancer_interface_facts(
    items: &mut [InventoryItem],
    listed: &[Option<&ListedResource>],
    listing: &super::super::aws_service_listings::InterfaceListing,
) {
    let mut by_load_balancer: HashMap<
        &str,
        Vec<&super::super::aws_service_listings::LoadBalancerInterface>,
    > = HashMap::new();
    for interface in &listing.interfaces {
        by_load_balancer
            .entry(interface.load_balancer.as_str())
            .or_default()
            .push(interface);
    }
    for (index, item) in items.iter_mut().enumerate() {
        let Some(resource) = listed.get(index).copied().flatten() else {
            continue;
        };
        let key = match item.resource.resource_type.as_str() {
            ELBV2_LOAD_BALANCER => super::super::aws_service_listings::elb_v2_interface_key(
                &item.resource.provider_resource_id,
            ),
            CLASSIC_LOAD_BALANCER => Some(text_at(&resource.properties, "LoadBalancerName"))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| resource.identifier.clone())
                .trim()
                .to_lowercase(),
            _ => String::new(),
        };
        if key.is_empty() {
            continue;
        }
        let found = by_load_balancer
            .get(key.as_str())
            .map_or(&[][..], Vec::as_slice);
        let mut addresses: Vec<String> = Vec::new();
        let mut subnets: Vec<String> = Vec::new();
        for interface in found {
            for address in &interface.addresses {
                if !addresses.contains(address) {
                    addresses.push(address.clone());
                }
            }
            if !interface.subnet_id.is_empty() && !subnets.contains(&interface.subnet_id) {
                subnets.push(interface.subnet_id.clone());
            }
        }
        item.properties
            .insert(INTERFACE_ADDRESSES.to_string(), json!(addresses));
        item.properties
            .insert(INTERFACE_SUBNETS.to_string(), json!(subnets));
        item.properties
            .insert(INTERFACES_READ.to_string(), Value::Bool(listing.is_read));
    }
}

/// Whether a Network or Classic Load Balancer passes on what a client wrote from its own
/// addresses, and its subnets' ranges (`addAwsPassOnLoadBalancerFacts`).
pub fn add_pass_on_load_balancer_facts(
    items: &mut [InventoryItem],
    listed: &[Option<&ListedResource>],
    target_groups: &[ListedResource],
    are_target_groups_listed: bool,
    subnets: &[ListedResource],
) {
    let mut subnet_ranges: HashMap<String, Vec<String>> = HashMap::new();
    for subnet in subnets {
        let id = Some(text_at(&subnet.properties, "SubnetId"))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| subnet.identifier.clone())
            .to_lowercase();
        if !id.is_empty() {
            let mut ranges = texts_at(&subnet.properties, "CidrBlock");
            ranges.extend(texts_at(&subnet.properties, "Ipv6CidrBlocks"));
            subnet_ranges.insert(id, ranges);
        }
    }
    for (index, item) in items.iter_mut().enumerate() {
        let Some(resource) = listed.get(index).copied().flatten() else {
            continue;
        };
        let resource_type = item.resource.resource_type.as_str();
        if resource_type != ELBV2_LOAD_BALANCER && resource_type != CLASSIC_LOAD_BALANCER {
            continue;
        }
        let declared = text_at(&resource.properties, "Type").to_lowercase();
        let is_network = resource_type == ELBV2_LOAD_BALANCER
            && (declared == "network"
                || (declared.is_empty()
                    && item
                        .resource
                        .provider_resource_id
                        .to_lowercase()
                        .contains(":loadbalancer/net/")));
        if resource_type == ELBV2_LOAD_BALANCER && !is_network {
            continue;
        }
        let mut ranges: Vec<String> = Vec::new();
        let mut unread: Vec<String> = Vec::new();
        for subnet in texts_at(&resource.properties, "Subnets") {
            match subnet_ranges
                .get(&subnet.to_lowercase())
                .filter(|found| !found.is_empty())
            {
                Some(found) => ranges.extend(found.iter().cloned()),
                None => unread.push(subnet),
            }
        }
        let mut unique_ranges: Vec<String> = Vec::new();
        for range in ranges {
            if !unique_ranges.contains(&range) {
                unique_ranges.push(range);
            }
        }
        item.properties
            .insert(SUBNET_CIDR_BLOCKS.to_string(), json!(unique_ranges));
        if !unread.is_empty() {
            item.properties
                .insert(UNREAD_SUBNETS.to_string(), json!(unread));
        }
        if is_network {
            let arn = item.resource.provider_resource_id.to_lowercase();
            let mut without: Vec<String> = Vec::new();
            let mut is_unknown = !are_target_groups_listed;
            for group in target_groups.iter().filter(|group| {
                texts_at(&group.properties, "LoadBalancerArns")
                    .iter()
                    .any(|load_balancer| load_balancer.to_lowercase() == arn)
            }) {
                match target_group_keeps_client_ip(group) {
                    None => is_unknown = true,
                    Some(false) => without.push(target_group_name(group)),
                    Some(true) => {}
                }
            }
            let preservation = if !without.is_empty() {
                "Off"
            } else if is_unknown {
                "Unknown"
            } else {
                "On"
            };
            item.properties.insert(
                CLIENT_IP_PRESERVATION.to_string(),
                Value::from(preservation),
            );
            if !without.is_empty() {
                item.properties
                    .insert(TARGET_GROUPS_WITHOUT_CLIENT_IP.to_string(), json!(without));
            }
        }
    }
}

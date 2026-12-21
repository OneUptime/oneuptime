//! WHICH SERVICE OF A CLOUD'S STATUS PAGE A PART IS IN, AND HOW IT IS CALLED TO A PROJECT (Node's
//! `Types/OpenStack/OpenStackStatusPageService.ts`, the part a notice reads).

use crate::project_notice::NoticePart;

/// `getFamilyOfServiceRow`: a worker's row is `region/family/host/binary`, and its family is the
/// service it is a worker of.
fn family_of_service_row(external_id: Option<&str>) -> &str {
    external_id.unwrap_or("").split('/').nth(1).unwrap_or("")
}

/// The status page services, with the API each is of (`OPENSTACK_STATUS_PAGE_SERVICES`).
const SERVICES: [(&str, &str); 6] = [
    ("Compute", "compute"),
    ("Networking", "network"),
    ("Block Storage", "volume"),
    ("Images", "image"),
    ("Identity", "identity"),
    ("Load Balancing", "load-balancer"),
];

/// `getOpenStackStatusPageServiceOfPart`: which row a failed part belongs to, or none: not
/// everything a cloud runs has a row, and a part with none still tells its project.
pub fn status_page_service_of_part(part: &NoticePart<'_>) -> Option<&'static str> {
    match part.kind {
        "Hypervisor" | "Instance" | "Flavor" | "BareMetalNode" | "AvailabilityZone" => {
            Some("Compute")
        }
        "Router" | "FloatingIp" | "Network" | "Subnet" => Some("Networking"),
        "Volume" | "StoragePool" | "Snapshot" | "Backup" => Some("Block Storage"),
        "Image" => Some("Images"),
        "LoadBalancer" | "LoadBalancerPool" | "Amphora" => Some("Load Balancing"),
        "Service" => match family_of_service_row(part.external_id) {
            "compute" => Some("Compute"),
            "network" => Some("Networking"),
            "volume" => Some("Block Storage"),
            _ => None,
        },
        "Api" => {
            if matches!(part.name, Some("compute" | "placement")) {
                return Some("Compute");
            }
            SERVICES
                .iter()
                .find(|(_, api)| Some(*api) == part.name)
                .map(|(service, _)| *service)
        }
        _ => None,
    }
}

/// `API_WORDS`.
fn api_words(name: &str) -> Option<&'static str> {
    Some(match name {
        "compute" => "The Compute API",
        "placement" => "The Placement API",
        "network" => "The Networking API",
        "volume" => "The Block Storage API",
        "image" => "The Image API",
        "identity" => "The Identity API",
        "orchestration" => "The Orchestration API",
        "container-infra" => "The Kubernetes clusters API",
        "baremetal" => "The Bare Metal API",
        "sharev2" => "The Shared File Systems API",
        "load-balancer" => "The Load Balancing API",
        _ => return None,
    })
}

/// `KIND_WORDS`.
fn kind_words(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "Hypervisor" => "A compute host",
        "AvailabilityZone" => "An availability zone",
        "Instance" => "An instance",
        "BareMetalNode" => "A bare metal node",
        "Router" => "A router",
        "FloatingIp" => "A floating IP",
        "Network" => "A network",
        "Volume" => "A volume",
        "StoragePool" => "A storage pool",
        "Stack" => "A stack",
        "ContainerCluster" => "A Kubernetes cluster",
        "Share" => "A share",
        "LoadBalancer" => "A load balancer",
        "LoadBalancerPool" => "A load balancer's pool",
        // The machine one runs in is Octavia's own business: what a project has is the load balancer.
        "Amphora" => "A load balancer",
        _ => return None,
    })
}

/// `describeOpenStackPartToAProject`: how a part is called to someone who only uses the cloud.
/// Never by its name: a host's name is something OpenStack itself keeps from a project.
pub fn describe_part_to_a_project(part: &NoticePart<'_>) -> &'static str {
    if part.kind == "Api" {
        return api_words(part.name.unwrap_or("")).unwrap_or("An API");
    }
    if part.kind == "Service" {
        return match family_of_service_row(part.external_id) {
            "compute" if part.name == Some("nova-compute") => "A compute host",
            "compute" => "A compute service",
            "network" => "A networking service",
            "volume" => "A block storage service",
            _ => "A service",
        };
    }
    kind_words(part.kind).unwrap_or("A part of the cloud")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part<'a>(kind: &'a str, name: Option<&'a str>, ext: Option<&'a str>) -> NoticePart<'a> {
        NoticePart {
            kind,
            name,
            external_id: ext,
            region_name: Some("RegionOne"),
        }
    }

    #[test]
    fn maps_every_service_and_api_family_to_status_page_and_project_words() {
        assert_eq!(
            status_page_service_of_part(&part(
                "Service",
                Some("cinder-volume"),
                Some("r1/volume/h1/cinder-volume")
            )),
            Some("Block Storage")
        );
        assert_eq!(
            status_page_service_of_part(&part("Api", Some("image"), None)),
            Some("Images")
        );
        for (api, words) in [
            ("placement", "The Placement API"),
            ("network", "The Networking API"),
            ("volume", "The Block Storage API"),
            ("image", "The Image API"),
            ("identity", "The Identity API"),
            ("orchestration", "The Orchestration API"),
            ("container-infra", "The Kubernetes clusters API"),
            ("baremetal", "The Bare Metal API"),
            ("sharev2", "The Shared File Systems API"),
            ("load-balancer", "The Load Balancing API"),
            ("other", "An API"),
        ] {
            assert_eq!(
                describe_part_to_a_project(&part("Api", Some(api), None)),
                words
            );
        }
        assert_eq!(
            describe_part_to_a_project(&part(
                "Service",
                Some("cinder-volume"),
                Some("r1/volume/h1/cinder-volume")
            )),
            "A block storage service"
        );
    }
}

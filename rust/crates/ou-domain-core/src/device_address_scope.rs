//! Which device an address is, seen from the probes that found something there (Node's
//! `DeviceAddressScope.ts`).
//!
//! Sites number their networks alike: an address names one device within its site, and never one
//! across the project. So whoever writes down what a probe found at an address, or ties something
//! to the device there, asks from where ([`seen_from`]):
//!
//! 1. it is the device there that the probes poll;
//! 2. else the only one there in a site they look into: one they poll a device of, or are the
//!    default probe of. Probes that are no site's look into the network outside the sites;
//! 3. else none: what they found is another network's.
//!
//! Devices that fit a step alike cannot be told apart, and none of them is picked. When nothing
//! says where the probes look, the only device at the address is taken for it; who must not guess
//! sees that in [`WhySeen::OnlyOneAtTheAddress`].

use serde::Serialize;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::iter::successors;
use std::slice;
use uuid::Uuid;

/// How far up a site's parents are asked for a default probe.
const MOST_PARENTS: usize = 64;

/// A device, as far as the rule reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceAt {
    /// The device.
    pub id: Uuid,
    /// Its site.
    pub site_id: Option<Uuid>,
    /// The probe that polls it.
    pub probe_id: Option<Uuid>,
}

/// A site, as far as the rule reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SiteAt {
    /// The site.
    pub id: Uuid,
    /// The site it is in.
    pub parent_id: Option<Uuid>,
    /// The default probe it names itself.
    pub probe_id: Option<Uuid>,
}

/// What probes see at an address (`DeviceSeenFrom`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeenAt {
    /// This device.
    Device(DeviceAt, WhySeen),
    /// These, which they cannot tell apart.
    Ambiguous(Vec<DeviceAt>, AmbiguousAddress),
    /// None of the project's devices.
    None,
}

impl SeenAt {
    /// The device that is seen, or those that cannot be told apart.
    pub fn devices(&self) -> &[DeviceAt] {
        match self {
            Self::Device(device, _) => slice::from_ref(device),
            Self::Ambiguous(devices, _) => devices,
            Self::None => &[],
        }
    }
}

/// Why a device is the one that probes see (`SeenDeviceReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WhySeen {
    /// They poll it.
    PolledByTheProbes,
    /// It is the only one at the address in the sites they look into.
    OnlyOneInTheirSites,
    /// Nothing says where they look, and it is the only one at the address.
    OnlyOneAtTheAddress,
}

/// Why probes cannot tell the devices at an address apart (`AmbiguousAddressReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AmbiguousAddress {
    /// They poll several of them.
    PollSeveral,
    /// Several of them are in sites the probes look into.
    SeveralInTheirSites,
    /// Nothing says where the probes look.
    ReachUnknown,
}

/// Where probes look (`ProbeReach`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeReach {
    /// The sites that were asked about and that they look into; `None` is the network outside the
    /// sites.
    sites: HashSet<Option<Uuid>>,
    /// Whether anything says where they look.
    is_known: bool,
}

impl ProbeReach {
    /// Of probes that look into `sites`, are in some site (`is_in_a_site`), and poll a device that
    /// is in none (`polls_outside`). Only probes that are no site's look into the network outside
    /// the sites: a site's probe that polls a device nobody put in a site yet would else take
    /// every other such device for its own.
    fn new(sites: impl IntoIterator<Item = Uuid>, is_in_a_site: bool, polls_outside: bool) -> Self {
        let mut sites: HashSet<Option<Uuid>> = sites.into_iter().map(Some).collect();
        let is_in_a_site = is_in_a_site || !sites.is_empty();
        if polls_outside && !is_in_a_site {
            sites.insert(None);
        }
        Self {
            sites,
            is_known: is_in_a_site || polls_outside,
        }
    }

    /// Whether the probes look into `site`.
    pub fn has(&self, site: Option<Uuid>) -> bool {
        self.sites.contains(&site)
    }

    /// Where `probes` look, as far as it takes to tell which of the devices at each of `addresses`
    /// they see (`NetworkDeviceService.readProbeReach`). Nothing is read where they poll one.
    pub async fn read(
        pool: &PgPool,
        project_id: Uuid,
        probes: &[Uuid],
        addresses: &[&[DeviceAt]],
    ) -> Result<Self, sqlx::Error> {
        let mut sites: HashSet<Uuid> = HashSet::new();
        let mut is_asked = false;
        for devices in addresses {
            if !devices.iter().any(|device| is_polled(device, probes)) {
                is_asked = true;
                sites.extend(devices.iter().filter_map(|device| device.site_id));
            }
        }
        if !is_asked || probes.is_empty() {
            return Ok(Self::default());
        }
        let facts = sqlx::query(
            r#"SELECT
                 EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = $1
                           AND "probeId" = ANY($2) AND "siteId" IS NOT NULL
                           AND "deletedAt" IS NULL)
                   OR EXISTS (SELECT 1 FROM "NetworkSite" WHERE "projectId" = $1
                                AND "probeId" = ANY($2) AND "deletedAt" IS NULL) AS "isInASite",
                 EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = $1
                           AND "probeId" = ANY($2) AND "siteId" IS NULL
                           AND "deletedAt" IS NULL) AS "pollsOutside""#,
        )
        .bind(project_id)
        .bind(probes)
        .fetch_one(pool)
        .await?;
        let sites: Vec<Uuid> = sites.into_iter().collect();
        Ok(Self::new(
            sites_reached(pool, project_id, probes, &sites, &[]).await?,
            facts.try_get("isInASite")?,
            facts.try_get("pollsOutside")?,
        ))
    }
}

/// Those of `sites` that `probes` poll a device of, `except` for these devices, and those they are
/// the default probe of: a site's own, or the nearest parent's that has one.
pub async fn sites_reached(
    pool: &PgPool,
    project_id: Uuid,
    probes: &[Uuid],
    sites: &[Uuid],
    except: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if sites.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        r#"WITH RECURSIVE up AS (
             SELECT s."_id" AS "site", s."probeId", s."parentSiteId", 0 AS "depth"
             FROM "NetworkSite" s
             WHERE s."_id" = ANY($3) AND s."projectId" = $1 AND s."deletedAt" IS NULL
             UNION ALL
             SELECT up."site", p."probeId", p."parentSiteId", up."depth" + 1
             FROM up JOIN "NetworkSite" p ON p."_id" = up."parentSiteId" AND p."deletedAt" IS NULL
             WHERE up."probeId" IS NULL AND up."depth" < 64
           )
           SELECT "site" FROM up WHERE "probeId" = ANY($2)
           UNION
           SELECT "siteId" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "probeId" = ANY($2) AND "siteId" = ANY($3)
             AND "_id" <> ALL($4) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(probes)
    .bind(sites)
    .bind(except)
    .fetch_all(pool)
    .await
}

/// Where each probe of a project looks, worked out from its devices and sites at once
/// (`buildProbeReachIndex`): for who asks it of every message.
#[derive(Debug, Default)]
pub struct ProbeReaches {
    by_probe: HashMap<Uuid, ProbeReach>,
    /// That of a probe that nothing says the place of.
    unknown: ProbeReach,
}

impl ProbeReaches {
    /// Of a project with these devices and sites.
    pub fn new(devices: impl IntoIterator<Item = DeviceAt>, sites: &[SiteAt]) -> Self {
        let mut looks_into: HashMap<Uuid, (HashSet<Uuid>, bool)> = HashMap::new();
        for device in devices {
            let Some(probe) = device.probe_id else {
                continue;
            };
            let (sites, polls_outside) = looks_into.entry(probe).or_default();
            match device.site_id {
                Some(site) => {
                    sites.insert(site);
                }
                None => *polls_outside = true,
            }
        }
        let by_id: HashMap<Uuid, &SiteAt> = sites.iter().map(|site| (site.id, site)).collect();
        for site in sites {
            let parent = |site: &&SiteAt| by_id.get(&site.parent_id?).copied();
            let mut up = successors(Some(site), parent).take(MOST_PARENTS);
            if let Some(probe) = up.find_map(|site| site.probe_id) {
                looks_into.entry(probe).or_default().0.insert(site.id);
            }
        }
        let reaches = looks_into
            .into_iter()
            .map(|(probe, (sites, outside))| (probe, ProbeReach::new(sites, false, outside)));
        Self {
            by_probe: reaches.collect(),
            unknown: ProbeReach::default(),
        }
    }

    /// Where `probe` looks.
    pub fn of(&self, probe: Uuid) -> &ProbeReach {
        self.by_probe.get(&probe).unwrap_or(&self.unknown)
    }
}

fn is_polled(device: &DeviceAt, probes: &[Uuid]) -> bool {
    device.probe_id.is_some_and(|probe| probes.contains(&probe))
}

/// Which of `devices`, all that the project has at one address, `probes` see there
/// (`pickDeviceSeenFrom`).
pub fn seen_from(devices: &[DeviceAt], probes: &[Uuid], reach: &ProbeReach) -> SeenAt {
    // Two spellings of an address may give one device twice.
    let mut once: Vec<DeviceAt> = Vec::with_capacity(devices.len());
    for device in devices {
        if !once.iter().any(|known| known.id == device.id) {
            once.push(*device);
        }
    }
    let of = |devices: Vec<DeviceAt>, why, ambiguous| match devices.as_slice() {
        [] => SeenAt::None,
        [only] => SeenAt::Device(*only, why),
        _ => SeenAt::Ambiguous(devices, ambiguous),
    };
    let polled: Vec<DeviceAt> = once
        .iter()
        .filter(|device| is_polled(device, probes))
        .copied()
        .collect();
    if !polled.is_empty() {
        return of(
            polled,
            WhySeen::PolledByTheProbes,
            AmbiguousAddress::PollSeveral,
        );
    }
    if reach.is_known {
        once.retain(|device| reach.has(device.site_id));
        return of(
            once,
            WhySeen::OnlyOneInTheirSites,
            AmbiguousAddress::SeveralInTheirSites,
        );
    }
    of(
        once,
        WhySeen::OnlyOneAtTheAddress,
        AmbiguousAddress::ReachUnknown,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(site: Option<Uuid>, probe: Option<Uuid>) -> DeviceAt {
        DeviceAt {
            id: Uuid::new_v4(),
            site_id: site,
            probe_id: probe,
        }
    }

    #[test]
    fn a_probe_sees_the_device_it_polls_else_the_only_one_of_its_sites() {
        let [one, two, other] = [(); 3].map(|()| Uuid::new_v4());
        let [first, second] = [(); 2].map(|()| Some(Uuid::new_v4()));
        let of_first = device(first, Some(one));
        let of_second = device(second, Some(two));
        let unplaced = device(None, None);
        let both = [of_first, of_second, of_first];
        let nowhere = ProbeReach::default();
        let in_first = ProbeReach::new(first, false, true);
        let in_both = ProbeReach::new([first, second].into_iter().flatten(), false, false);
        let outside = ProbeReach::new([], false, true);
        for (devices, probes, reach, expected) in [
            (
                &both[..],
                vec![two],
                &in_first,
                SeenAt::Device(of_second, WhySeen::PolledByTheProbes),
            ),
            (
                &both,
                vec![one, two],
                &nowhere,
                SeenAt::Ambiguous(vec![of_first, of_second], AmbiguousAddress::PollSeveral),
            ),
            (
                &both,
                vec![other],
                &in_first,
                SeenAt::Device(of_first, WhySeen::OnlyOneInTheirSites),
            ),
            (
                &both,
                vec![other],
                &in_both,
                SeenAt::Ambiguous(
                    vec![of_first, of_second],
                    AmbiguousAddress::SeveralInTheirSites,
                ),
            ),
            (&[of_second], vec![other], &in_first, SeenAt::None),
            // A site's probe has nothing to do with what is in no site, and the other way round.
            (&[unplaced], vec![other], &in_first, SeenAt::None),
            (&[of_first], vec![other], &outside, SeenAt::None),
            (
                &[unplaced, of_first],
                vec![other],
                &outside,
                SeenAt::Device(unplaced, WhySeen::OnlyOneInTheirSites),
            ),
            (
                &[of_first],
                vec![other],
                &nowhere,
                SeenAt::Device(of_first, WhySeen::OnlyOneAtTheAddress),
            ),
            (
                &both,
                vec![],
                &nowhere,
                SeenAt::Ambiguous(vec![of_first, of_second], AmbiguousAddress::ReachUnknown),
            ),
            (&[], vec![one], &nowhere, SeenAt::None),
        ] {
            let seen = seen_from(devices, &probes, reach);
            assert_eq!(seen, expected, "{devices:?} from {probes:?} in {reach:?}");
        }
    }

    #[test]
    fn a_probe_looks_into_the_sites_it_polls_in_and_those_it_is_the_default_probe_of() {
        let [hub, branch, roamer, idle] = [(); 4].map(|()| Uuid::new_v4());
        let [region, shop, kiosk, depot] = [(); 4].map(|()| Uuid::new_v4());
        let site = |id, parent_id, probe_id| SiteAt {
            id,
            parent_id,
            probe_id,
        };
        let sites = [
            site(region, None, Some(hub)),
            site(shop, Some(region), Some(branch)),
            // It takes its shop's probe.
            site(kiosk, Some(shop), None),
            site(depot, Some(region), None),
        ];
        let devices = [
            device(Some(depot), Some(branch)),
            device(None, Some(branch)),
            device(None, Some(roamer)),
            device(Some(depot), None),
        ];
        let reaches = ProbeReaches::new(devices, &sites);
        for (probe, expected) in [
            (hub, vec![Some(region), Some(depot)]),
            (branch, vec![Some(shop), Some(kiosk), Some(depot)]),
            (roamer, vec![None]),
            (idle, vec![]),
        ] {
            let reach = reaches.of(probe);
            assert_eq!(reach.sites, HashSet::from_iter(expected.iter().copied()));
            assert_eq!(reach.is_known, !expected.is_empty());
        }
        // Two sites that are each in the other end nowhere.
        let turning = [site(shop, Some(kiosk), None), site(kiosk, Some(shop), None)];
        assert!(ProbeReaches::new([], &turning).by_probe.is_empty());
    }
}

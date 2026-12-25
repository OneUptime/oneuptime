//! What the sites below each site of a level add up to (Node's `NetworkSiteHierarchyUtil` and
//! `NetworkSiteMapUtil`).

use super::super::fleet::HealthCounts;
use super::super::reads::Statuses;
use super::Site;
use std::collections::HashMap;

/// Shorter than this, the mean of points on a sphere has no direction: they lie opposite each
/// other.
const NO_DIRECTION: f64 = 1e-9;

/// A place on the map, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Place {
    pub latitude: f64,
    pub longitude: f64,
}

impl Place {
    /// The place two columns name, if there is one: a longitude imported into the latitude's
    /// column is none.
    pub(super) fn of(latitude: Option<f64>, longitude: Option<f64>) -> Option<Self> {
        let (latitude, longitude) = (latitude?, longitude?);
        ((-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude)).then_some(
            Self {
                latitude,
                longitude,
            },
        )
    }
}

/// The middle of places on the sphere: across the date line, a mean of the numbers would lie on
/// the other side of the world.
fn middle(places: &[Place]) -> Option<Place> {
    let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
    for place in places {
        let latitude = place.latitude.to_radians();
        let longitude = place.longitude.to_radians();
        x += latitude.cos() * longitude.cos();
        y += latitude.cos() * longitude.sin();
        z += latitude.sin();
    }
    let count = places.len() as f64;
    let (x, y, z) = (x / count, y / count, z / count);
    // Of no places at all this is not a number, and so not longer than anything.
    ((x * x + y * y + z * z).sqrt() >= NO_DIRECTION).then(|| Place {
        latitude: z.atan2((x * x + y * y).sqrt()).to_degrees(),
        longitude: y.atan2(x).to_degrees(),
    })
}

/// A site of the level with every site below it.
#[derive(Debug, Clone, Default)]
pub(super) struct Rollup {
    /// The sites directly below it.
    pub child_sites: i64,
    /// Those of the lowest level: the site alone, if it is one.
    pub units: i64,
    pub operational_units: i64,
    pub devices: HealthCounts,
    pub located: i64,
    pub unlocated: i64,
    pub worst_priority: i64,
    own_place: Option<Place>,
    places: Vec<Place>,
    is_a_unit: bool,
    is_any_operational: bool,
    is_any_not_operational: bool,
}

impl Rollup {
    /// Counts a site in.
    fn add(&mut self, site: &Site, statuses: &Statuses) {
        let status = site.status.as_ref().and_then(|id| statuses.get(id));
        if let Some(status) = status {
            self.worst_priority = self.worst_priority.max(status.priority);
            if status.is_operational_state {
                self.is_any_operational = true;
            } else {
                self.is_any_not_operational = true;
            }
        }
        match site.place() {
            Some(place) => {
                self.places.push(place);
                self.located += 1;
            }
            None => self.unlocated += 1,
        }
        // A site of the lowest level is one unit, whatever is below it.
        if site.is_unit_level && !self.is_a_unit {
            self.units += 1;
            if status.is_some_and(|status| status.is_operational_state) {
                self.operational_units += 1;
            }
        }
    }

    /// Where the site is shown, and whether that is only the middle of the sites below it.
    pub(super) fn place(&self) -> Option<(Place, bool)> {
        match self.own_place {
            Some(place) => Some((place, false)),
            None => middle(&self.places).map(|place| (place, true)),
        }
    }

    /// Whether everything that says how it is is operational; nothing says when nothing does.
    pub(super) fn is_operational(&self) -> Option<bool> {
        if self.is_any_not_operational {
            return Some(false);
        }
        self.is_any_operational.then_some(true)
    }
}

/// The sites of a level, each with what is below it.
pub(super) struct Rollups<'a> {
    by_child: HashMap<&'a str, Rollup>,
    /// The site of the level each site is, or is below.
    child_of: HashMap<&'a str, &'a str>,
}

impl<'a> Rollups<'a> {
    /// Of the sites of a level and those below them; `below` may name those of the level too.
    pub(super) fn of(children: &'a [Site], below: &'a [Site], statuses: &Statuses) -> Self {
        let mut by_child: HashMap<&str, Rollup> = HashMap::with_capacity(children.len());
        let mut child_of: HashMap<&str, &str> = HashMap::with_capacity(below.len());
        for child in children {
            let mut rollup = Rollup::default();
            rollup.add(child, statuses);
            rollup.own_place = child.place();
            rollup.is_a_unit = child.is_unit_level;
            by_child.insert(&child.id, rollup);
            child_of.insert(&child.id, &child.id);
        }
        for site in below {
            if by_child.contains_key(site.id.as_str()) {
                continue;
            }
            let parent = site.parent.as_deref();
            if let Some(above) = parent.and_then(|parent| by_child.get_mut(parent)) {
                above.child_sites += 1;
            }
            let Some(child) = site
                .above()
                .chain(parent)
                .find_map(|id| by_child.get_key_value(id).map(|(child, _)| *child))
            else {
                continue;
            };
            child_of.insert(&site.id, child);
            if let Some(rollup) = by_child.get_mut(child) {
                rollup.add(site, statuses);
            }
        }
        Self { by_child, child_of }
    }

    /// Counts in devices at a site.
    pub(super) fn add_devices(&mut self, site: &str, devices: HealthCounts) {
        let child = self.child_of.get(site);
        if let Some(rollup) = child.and_then(|child| self.by_child.get_mut(child)) {
            rollup.devices.add(devices);
        }
    }

    pub(super) fn of_child(&self, id: &str) -> Option<&Rollup> {
        self.by_child.get(id)
    }
}

//! What an instance used, worked out of what real clouds said of instances doing known things
//! (`Tests/Ops/openstack-e2e/instance-metrics.sh`): `ou-burner` spins on its one vCPU, writes to its
//! disk and sends packets, `ou-running` is idle and `ou-stopped` is shut off. Each scene has both
//! exporters, read every 30 seconds at the same moments; Ceilometer measured once a minute.

use super::tests::{envelope_of, points, FixturePoint};
use super::*;
use ou_testkit::ExportedSeries;
use serde_json::json;
use std::error::Error;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

const RECORDINGS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../packages/Common/Tests/Fixtures/OpenStack"
);
const RELEASES: [&str; 4] = ["epoxy-ovn", "flamingo-ovn", "gazpacho-ovn", "hibiscus-ovn"];
const MIB: f64 = 1024.0 * 1024.0;

#[derive(Debug)]
struct Recording {
    /// When each reading was, and what the two exporters answered.
    readings: Vec<(u64, String, String)>,
    /// The instances' ids, by their names.
    instances: BTreeMap<String, String>,
    placements: HashMap<String, Placement>,
}

impl Recording {
    fn load(release: &str) -> Result<Self, Box<dyn Error>> {
        let folder = Path::new(RECORDINGS).join(release).join("instance-metrics");
        let mut scrapes: Vec<PathBuf> = Vec::new();
        for entry in fs::read_dir(&folder)? {
            let path = entry?.path();
            if path.is_dir() {
                scrapes.push(path);
            }
        }
        scrapes.sort();
        let mut readings = Vec::new();
        for scrape in scrapes {
            let at: u64 = fs::read_to_string(scrape.join("at.txt"))?.trim().parse()?;
            let libvirt = fs::read_to_string(scrape.join("libvirt.prom"))?;
            let ceilometer = fs::read_to_string(scrape.join("ceilometer.prom"))?;
            readings.push((at * 1000, libvirt, ceilometer));
        }
        let servers: Vec<Value> =
            serde_json::from_str(&fs::read_to_string(folder.join("servers.json"))?)?;
        let mut instances = BTreeMap::new();
        let mut placements = HashMap::new();
        for server in &servers {
            let text = |key: &str| server[key].as_str().map(str::to_string);
            let id = text("ID").ok_or("an instance without an id")?;
            instances.insert(text("Name").unwrap_or_default(), id.clone());
            // As the inventory has them: a flavor of one vCPU, on a host of 4 threads and 15982 MiB.
            let placement = Placement {
                hypervisor_name: text("Host"),
                region_name: Some("RegionOne".to_string()),
                project_id: text("Project ID"),
                aggregates: Vec::new(),
                capacity: HostCapacity {
                    cores: Some(4.0),
                    memory_bytes: Some(15_982.0 * MIB),
                },
                vcpus: (text("Flavor").as_deref() == Some("ou.tiny")).then_some(1.0),
            };
            placements.insert(id, placement);
        }
        Ok(Self {
            readings,
            instances,
            placements,
        })
    }

    /// What is worked out of every reading of `source`, of the lines that `keeps` lets through, sent
    /// in `parts` batches each.
    fn replayed(
        &self,
        source: Source,
        parts: usize,
        keeps: impl Fn(&str) -> bool,
    ) -> Result<Vec<FixturePoint>, Box<dyn Error>> {
        let mut states = States::new();
        let mut all = Vec::new();
        for (at, libvirt, ceilometer) in &self.readings {
            let answer = if source == Source::Libvirt {
                libvirt
            } else {
                ceilometer
            };
            let mut batches = vec![Vec::new(); parts];
            for (line, series) in ExportedSeries::read(answer)?.into_iter().enumerate() {
                if keeps(&series.metric) {
                    // The host the exporter runs on, as the agent's collector says it.
                    let mut labels = series.labels;
                    labels.insert(EXPORTER_HOST_LABEL.to_string(), "127.0.0.1".to_string());
                    batches[line % parts].push(json!({
                        "metric": series.metric, "value": series.value, "labels": labels,
                    }));
                }
            }
            for batch in batches {
                let envelope = envelope_of(&Value::Array(batch), *at);
                let samples = read_samples(&envelope);
                let choice = CloudChoice::default();
                let decision = apply(samples, &mut states, &self.placements, &choice);
                all.extend(points(&decision.metrics));
            }
        }
        Ok(all)
    }
}

/// The readings of `metric`, of the instance `id` and one of its devices, or of the host for none.
fn readings_of(points: &[FixturePoint], metric: &str, id: Option<&str>, device: &str) -> Vec<f64> {
    let of = points.iter().filter(|(name, _, _, _, labels)| {
        let label = |key: &str| labels.get(key).map(String::as_str);
        name == metric
            && label("openstack.instance.id") == id
            && (device.is_empty() || label("device") == Some(device))
    });
    of.map(|(_, _, value, _, _)| *value).collect()
}

#[allow(clippy::cast_precision_loss)]
fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// Both exporters tell the same of one instance, and what they tell is what it did: a rate worked
/// out of the time between two readings, where the exporter measured less often, would be twice as
/// high and then nothing.
#[test]
fn what_an_instance_used_is_read_alike_from_either_exporter() -> Result<(), Box<dyn Error>> {
    for release in RELEASES {
        let recording = Recording::load(release)?;
        assert!(recording.readings.len() > 5, "{release}");
        let id = |name: &str| {
            recording
                .instances
                .get(name)
                .cloned()
                .ok_or_else(|| name.to_string())
        };
        let (burner, idle, stopped) = (id("ou-burner")?, id("ou-running")?, id("ou-stopped")?);
        let mut told = Vec::new();
        for source in [Source::Libvirt, Source::Ceilometer] {
            let all = recording.replayed(source, 1, |_| true)?;
            let what = format!("{release}, {}", source.name());
            let within = |metric: &str, instance: Option<&str>, range: Range<f64>| {
                let values = readings_of(&all, metric, instance, "");
                assert!(
                    values.len() >= 2,
                    "{what}: {metric} has {} readings",
                    values.len()
                );
                for value in values {
                    assert!(
                        range.contains(&value),
                        "{what}: {metric} of {value}, not {range:?}"
                    );
                }
            };
            within("openstack.instance.cpu.usage", Some(&burner), 0.95..1.05);
            within(
                "openstack.instance.cpu.utilization",
                Some(&burner),
                95.0..105.0,
            );
            within("openstack.instance.cpu.usage", Some(&idle), 1e-6..0.02);
            // What its guest uses, and not the 128 MiB of its flavor.
            let used = 20.0 * MIB..77.0 * MIB;
            within("openstack.instance.memory.usage", Some(&idle), used);
            within("openstack.instance.disk.read.rate", Some(&burner), 0.0..MIB);

            let of_stopped = all
                .iter()
                .filter(|(.., labels)| labels.get("openstack.instance.id") == Some(&stopped));
            assert_eq!(
                of_stopped.count(),
                0,
                "{what}: an instance that is off uses nothing"
            );

            // Its host: three instances run on it, one of its four threads is busy.
            let host = |metric: &str| {
                let name = format!("openstack.hypervisor.instances.{metric}");
                readings_of(&all, &name, None, "")
                    .last()
                    .copied()
                    .unwrap_or(f64::NAN)
            };
            assert_eq!(host("reporting"), 3.0, "{what}");
            for (metric, range) in [
                ("cpu.usage", 0.95..1.1),
                ("cpu.utilization", 24.0..28.0),
                ("memory.resident", 510.0 * MIB..600.0 * MIB),
                ("memory.utilization", 3.0..4.0),
            ] {
                let value = host(metric);
                assert!(
                    range.contains(&value),
                    "{what}: {metric} of its host is {value}"
                );
            }
            told.push(all);
        }
        let [libvirt, ceilometer] = &told[..] else {
            return Err("two exporters".into());
        };

        for (metric, device, range) in [
            ("cpu.usage", "", 0.97..1.03),
            ("memory.resident", "", 0.98..1.02),
            ("disk.write.rate", "vda", 0.8..1.25),
            ("disk.write.latency", "vda", 0.6..1.6),
            ("network.transmit.rate", "", 0.7..1.4),
        ] {
            let of = |points: &[FixturePoint]| {
                let metric = format!("openstack.instance.{metric}");
                mean(&readings_of(points, &metric, Some(&burner), device))
            };
            let (one, other) = (of(libvirt), of(ceilometer));
            assert!(one > 0.0, "{release}: {metric} of {one}");
            let ratio = other / one;
            assert!(
                range.contains(&ratio),
                "{release}: {metric} of {one} and {other}"
            );
        }

        // One shape: the same series in the same units, but for the time a vCPU waited, which
        // Ceilometer does not tell yet.
        let shapes = |points: &[FixturePoint]| -> BTreeSet<(String, String, Vec<String>)> {
            let shape = points.iter().map(|(name, unit, _, _, labels)| {
                (name.clone(), unit.clone(), labels.keys().cloned().collect())
            });
            shape.collect()
        };
        let (mut of_libvirt, of_ceilometer) = (shapes(libvirt), shapes(ceilometer));
        let waited = "openstack.instance.cpu.contention";
        for share in readings_of(libvirt, waited, Some(&burner), "") {
            assert!(
                (0.0..5.0).contains(&share),
                "{release}: it waited {share} percent"
            );
        }
        assert!(
            of_libvirt.iter().any(|(name, ..)| name == waited),
            "{release}"
        );
        of_libvirt.retain(|(name, ..)| name != waited);
        assert_eq!(of_libvirt, of_ceilometer, "{release}");

        // A reading that repeats what Ceilometer measured before is no new one.
        let measured = readings_of(
            ceilometer,
            "openstack.instance.cpu.usage",
            Some(&burner),
            "",
        );
        assert!(
            measured.len() <= recording.readings.len().div_ceil(2),
            "{release}"
        );
    }
    Ok(())
}

/// A collector sends a reading in as many batches as it likes, and an exporter that was not asked for
/// everything says less, not something else.
#[test]
fn an_instance_is_read_alike_however_its_readings_come() -> Result<(), Box<dyn Error>> {
    let cpu = "openstack.instance.cpu.usage";
    for release in RELEASES {
        let recording = Recording::load(release)?;
        let burner = recording.instances.get("ou-burner").map(String::as_str);
        for source in [Source::Libvirt, Source::Ceilometer] {
            let whole = recording.replayed(source, 1, |_| true)?;
            let whole = mean(&readings_of(&whole, cpu, burner, ""));
            for parts in [3, 17] {
                let split = recording.replayed(source, parts, |_| true)?;
                let split = mean(&readings_of(&split, cpu, burner, ""));
                let what = format!("{release}, {} in {parts} batches", source.name());
                assert!(
                    (split - whole).abs() < 0.005,
                    "{what}: {split} and not {whole}"
                );
            }
        }

        // What Ceilometer's own polling.yaml does not ask for.
        let shipped = recording.replayed(Source::Ceilometer, 1, |metric| {
            !metric.ends_with("_latency")
                && !["ceilometer_vcpus", "ceilometer_memory_resident"].contains(&metric)
        })?;
        let share = readings_of(&shipped, "openstack.instance.cpu.utilization", burner, "");
        assert!(share.len() >= 2, "{release}");
        for share in share {
            // Its flavor says that it has one vCPU.
            assert!((95.0..105.0).contains(&share), "{release}: {share} percent");
        }
        for (name, ..) in &shipped {
            let is_made_up = name.ends_with("latency") || name.contains("memory.resident");
            assert!(!is_made_up, "{release}: {name}");
        }
    }
    Ok(())
}

use ou_cache::LocalCacheBackend;

use super::*;

const PROJECT_ID: Uuid = Uuid::from_u128(0x7e57_0000_0000_4000_8000_0000_0000_0001);

/// A look `hours` after the first.
fn at(hours: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_798_200_000 + hours * 3600, 0).unwrap_or_default()
}

fn gate(services: &[&str], reads: usize) -> PastGate {
    PastGate {
        services: services.iter().map(ToString::to_string).collect(),
        reads,
    }
}

fn read(services: &[&str]) -> HashMap<String, bool> {
    services
        .iter()
        .map(|service| (service.to_string(), true))
        .collect()
}

/// A look at these gates whose every read is answered: the services it read, in their order.
fn look(turns: &mut Turns, now: DateTime<Utc>, gates: &[PastGate]) -> Vec<String> {
    let turn = turns.whose_turn(gates);
    let read = turn.iter().map(|service| (service.clone(), true)).collect();
    turns.note(now, gates, &read, false);
    turn
}

#[test]
fn the_first_look_reads_the_heaviest_of_each_gate() {
    let turns = Turns::new(TelemetryAiLane::Trace);
    let gates = [
        gate(&["f1", "f2", "f3", "f4"], 3),
        gate(&["s1", "s2", "s3", "s4"], 3),
        gate(&[], 3),
    ];
    assert_eq!(
        turns.whose_turn(&gates),
        ["f1", "s1", "f2", "s2", "f3", "s3"]
    );
    assert!(turns.whose_turn(&[]).is_empty());
}

#[test]
fn the_next_looks_go_on_with_the_services_read_longest_ago() {
    let mut turns = Turns::new(TelemetryAiLane::Trace);
    let gates = [gate(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"], 3)];
    let looks: Vec<Vec<String>> = (0..5)
        .map(|hour| look(&mut turns, at(hour), &gates))
        .collect();
    assert_eq!(
        looks,
        [
            ["a", "b", "c"],
            ["d", "e", "f"],
            ["g", "h", "i"],
            ["j", "a", "b"],
            ["c", "d", "e"],
        ]
    );
}

#[test]
fn a_new_problem_comes_before_the_known_ones() {
    // Before any look is remembered, the services with a finding are the known ones.
    let mut turns = Turns {
        with_findings: HashSet::from(["a".to_string(), "b".to_string()]),
        ..Turns::new(TelemetryAiLane::Trace)
    };
    let gates = [gate(&["a", "b", "c", "d"], 3)];
    assert_eq!(look(&mut turns, at(0), &gates), ["c", "d", "a"]);
    // One that is past a gate for the first time, and the lightest of all.
    let gates = [gate(&["a", "b", "c", "d", "new"], 1)];
    assert_eq!(look(&mut turns, at(1), &gates), ["new"]);
    assert_eq!(look(&mut turns, at(2), &gates), ["b"]);
}

#[test]
fn a_service_past_several_gates_is_read_for_all_of_them_at_once() {
    let mut turns = Turns::new(TelemetryAiLane::Trace);
    let gates = [gate(&["a", "b"], 1), gate(&["a", "c"], 1)];
    assert_eq!(services_past(&gates), ["a", "b", "c"]);
    assert_eq!(look(&mut turns, at(0), &gates), ["a"]);
    assert_eq!(look(&mut turns, at(1), &gates), ["b", "c"]);
    assert_eq!(look(&mut turns, at(2), &gates), ["a"]);
}

#[test]
fn a_service_past_a_gate_now_and_then_is_not_new_each_time() {
    let mut turns = Turns::new(TelemetryAiLane::Trace);
    assert_eq!(look(&mut turns, at(0), &[gate(&["a"], 1)]), ["a"]);
    assert_eq!(look(&mut turns, at(1), &[gate(&["b"], 1)]), ["b"]);
    let both = [gate(&["b", "a"], 1)];
    assert_eq!(look(&mut turns, at(2), &both), ["a"]);
    // Past none for a day, it is forgotten.
    for (hour, is_remembered) in [(25, true), (26, false)] {
        look(&mut turns, at(hour), &[gate(&["b"], 1)]);
        assert_eq!(
            turns.remembered.services.contains_key("a"),
            is_remembered,
            "after {hour} hours"
        );
    }
}

/// Each of a service's metrics takes a turn of its own; those named with an ID take one together.
#[test]
fn a_metric_takes_a_turn_of_its_own() {
    let service = "7E570000-0000-4000-8000-00000000000A";
    let turn = |metric: &str| turn_of(service, Some(metric));
    assert_eq!(turn_of(service, None), service.to_lowercase());
    assert_eq!(turn("job.1041.size"), turn("Job.2077.size"));
    let names = ["job.size", "job.1041.size", "job.length"];
    let turns: HashSet<String> = names.map(turn).into_iter().collect();
    assert_eq!(turns.len(), 3, "{turns:?}");
    assert!(!turns.contains(&turn_of(service, None)));
}

/// What no look has read and has no finding is not remembered: a service whose metrics have new
/// names every hour leaves nothing behind.
#[test]
fn only_what_was_read_or_has_a_finding_is_remembered() {
    let mut turns = Turns {
        with_findings: HashSet::from(["known".to_string()]),
        ..Turns::new(TelemetryAiLane::Metric)
    };
    turns.note(
        at(0),
        &[gate(&["read", "known", "waits"], 1)],
        &read(&["read"]),
        false,
    );
    let remembered: Vec<&String> = turns.remembered.services.keys().collect();
    assert_eq!(remembered, ["known", "read"]);
    assert_eq!(
        turns.whose_turn(&[gate(&["read", "known", "waits"], 3)]),
        ["waits", "known", "read"]
    );
}

#[tokio::test]
async fn a_look_that_left_a_service_waiting_does_not_say_its_problem_is_gone() {
    let lane = TelemetryAiLane::Trace;
    let (first, second) = ("waits".to_string(), "comes".to_string());
    let (waits, comes) = (Some(first.as_str()), Some(second.as_str()));
    let gates = [gate(&[&first, &second], 1)];
    let cache = LocalCacheBackend::new(10);

    // Both were read in the first look, and since then only the second.
    let mut turns = Turns::new(lane);
    turns.note(at(0), &gates, &read(&[&first, &second]), false);
    for hour in 1..=5 {
        turns.note(at(hour), &gates, &read(&[&second]), false);
    }
    turns.keep(&cache, PROJECT_ID).await;
    let still_found = StillFound::load(&cache, PROJECT_ID).await;
    // Where the last looks came, and for all that no look remembers, it is the last two looks.
    assert_eq!(still_found.since(lane, comes, at(5)), at(3));
    assert_eq!(still_found.since(lane, None, at(5)), at(3));
    assert_eq!(still_found.since(TelemetryAiLane::Log, waits, at(5)), at(3));
    assert_eq!(StillFound::default().since(lane, waits, at(5)), at(3));
    // Where they did not, what the first look found is still being found.
    assert!(still_found.since(lane, waits, at(5)) <= at(0));
    let (services, since) = still_found.waited(lane, at(5));
    assert_eq!(services, std::slice::from_ref(&first));
    assert_eq!(since, [still_found.since(lane, waits, at(5))]);
    assert!(still_found.waited(TelemetryAiLane::Log, at(5)).0.is_empty());

    // Two looks that came without finding it say it is gone; one does not.
    for (hour, is_found) in [(6, true), (7, false)] {
        turns.note(at(hour), &gates, &read(&[&first]), false);
        turns.keep(&cache, PROJECT_ID).await;
        let still_found = StillFound::load(&cache, PROJECT_ID).await;
        let since = still_found.since(lane, waits, at(hour));
        assert_eq!(since <= at(0), is_found, "look {hour}: {since}");
    }
}

#[test]
fn a_read_or_a_gate_that_failed_says_of_no_problem_that_it_is_gone() {
    let gates = [gate(&["a"], 1)];
    let came = |turns: &Turns| {
        turns
            .remembered
            .services
            .get("a")
            .map(|service| service.came_at)
    };
    let mut turns = Turns::new(TelemetryAiLane::Log);
    look(&mut turns, at(0), &gates);
    let before = came(&turns);
    assert_eq!(
        before,
        Some([at(0).timestamp_millis(), at(-1).timestamp_millis()])
    );

    // Its reads were not all answered: it had its turn all the same.
    turns.note(
        at(1),
        &gates,
        &HashMap::from([("a".to_string(), false)]),
        false,
    );
    assert_eq!(came(&turns), before);
    assert_eq!(
        look(&mut turns.clone(), at(2), &[gate(&["a", "b"], 1)]),
        ["b"]
    );
    // What a gate is put on could not be read: it may be past it, or not.
    turns.note(at(2), &gates, &read(&["a"]), true);
    turns.note(at(3), &[gate(&[], 1)], &read(&[]), true);
    assert_eq!(came(&turns), before);
    // Past no gate in a look that put them all: there is nothing to find there.
    turns.note(at(4), &[gate(&[], 1)], &read(&[]), false);
    assert_eq!(
        came(&turns),
        Some([at(4).timestamp_millis(), at(0).timestamp_millis()])
    );
}

#[tokio::test]
async fn a_service_whose_finding_was_past_the_cap_comes_first_again() -> Result<(), String> {
    let lane = TelemetryAiLane::Trace;
    let ids: Vec<String> = (1..=3).map(|n| Uuid::from_u128(n).to_string()).collect();
    let gates = [PastGate {
        services: ids.clone(),
        reads: 1,
    }];
    let cache = LocalCacheBackend::new(10);
    let mut turns = Turns::new(lane);
    for hour in 0..3 {
        look(&mut turns, at(hour), &gates);
    }
    assert_eq!(turns.whose_turn(&gates), ids[..1]);
    turns.keep(&cache, PROJECT_ID).await;

    // An exception's insight has no turns to take.
    let past_cap = [
        ("NewException", ids[0].clone()),
        ("TraceSlowOperation", ids[2].clone()),
    ];
    come_first(&cache, PROJECT_ID, &past_cap).await;
    turns.remembered = Remembered::load(&cache, PROJECT_ID, lane).await;
    assert_eq!(turns.whose_turn(&gates), ids[2..]);

    // What this version cannot read is no memory.
    cache
        .set(
            &Remembered::key(PROJECT_ID, lane),
            "not ours".to_string(),
            KEPT_FOR,
        )
        .await
        .map_err(|error| error.to_string())?;
    assert_eq!(
        Remembered::load(&cache, PROJECT_ID, lane).await,
        Remembered::default()
    );
    Ok(())
}

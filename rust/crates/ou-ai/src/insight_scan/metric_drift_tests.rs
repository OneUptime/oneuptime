use super::min_absolute_delta;

#[test]
fn min_absolute_delta_covers_all_units_and_name_fallbacks() {
    assert_eq!(min_absolute_delta("cpu.usage", Some("%")), 5.0);
    assert_eq!(min_absolute_delta("cpu.utilization", Some("1")), 0.05);
    assert_eq!(min_absolute_delta("req.dur", Some("ns")), 1_000_000.0);
    assert_eq!(min_absolute_delta("req.dur", Some("us")), 1_000.0);
    assert_eq!(min_absolute_delta("req.dur", Some("ms")), 5.0);
    assert_eq!(min_absolute_delta("req.dur", Some("s")), 0.01);
    assert_eq!(min_absolute_delta("job.dur", Some("min")), 0.1);
    assert_eq!(min_absolute_delta("job.dur", Some("hr")), 0.05);

    assert_eq!(
        min_absolute_delta("process.memory.rss", Some("By")),
        1_048_576.0
    );
    assert_eq!(min_absolute_delta("net.io.sent", Some("bytes")), 1_024.0);
    assert_eq!(
        min_absolute_delta("disk.storage.used", Some("KiB")),
        1_024.0
    );
    assert_eq!(min_absolute_delta("net.packet.size", Some("KB")), 1.0);
    assert_eq!(min_absolute_delta("heap.used", Some("MiB")), 1.0);
    assert_eq!(min_absolute_delta("disk.used", Some("GiB")), 0.05);
    assert_eq!(min_absolute_delta("http.rps", Some("req/s")), 0.5);

    assert_eq!(min_absolute_delta("cpu_percent", None), 5.0);
    assert_eq!(min_absolute_delta("pool_utilization", None), 0.05);
    assert_eq!(min_absolute_delta("request_latency_ms", None), 5.0);
    assert_eq!(min_absolute_delta("request_duration_seconds", None), 0.01);
    assert_eq!(min_absolute_delta("heap_bytes", None), 1_048_576.0);
    assert_eq!(min_absolute_delta("payload_bytes", None), 1_024.0);
}

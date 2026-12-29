# ADR-002: Zero-Broker Local-Disk WAL & Native Postgres Job Queue vs. Optional External Brokers

- **Status:** Accepted (rows reach ClickHouse as lines of JSON, not as `RowBinary`: [ADR-007](ADR-007-rows-as-lines-of-json.md))
- **Date:** 2026-12-11 (amended 2026-12-29)
- **Tracking:** `#13708` (Parent: `#13707`, Master Epic: `#13706`)

## Context

Today OneUptime requires Valkey/Redis and BullMQ for both control-plane background jobs and telemetry ingest buffering, consuming significant memory and complicating self-hosted operations. Adding Kafka or NATS as a mandatory dependency for self-hosters would trade one operational burden for a heavier one.

At the same time, telemetry ingestion (OTLP logs, traces, metrics, profiles, RUM replays) must tolerate short ClickHouse restarts or burst traffic without dropping acknowledged payloads or OOM-killing the server, while OneUptime Cloud operates multi-AZ ingest clusters where stateless ingest pods may want a replicated durable broker.

## Decision

1. **Telemetry Ingest Buffering (`ou-db-ch`):**
   - Introduce an `IngestBuffer` trait behind which all telemetry ingest pipelines write batched ClickHouse payloads.
   - Make **`LocalDiskWal` (bounded, fsync-durable, CRC32-framed local-disk ring buffer + in-process Rust batcher → ClickHouse `JSONEachRow`)** the default implementation everywhere—requiring **zero external message brokers** for self-hosted and single-node installs.
   - Enforce a strict configurable disk budget (`max_bytes`): when full during prolonged ClickHouse downtime, return explicit backpressure (`429 Too Many Requests` / `503 Service Unavailable` with `Retry-After`) rather than growing unboundedly in memory or filling the host disk.
   - Keep `IngestBuffer` cleanly trait-abstracted so an optional **NATS JetStream or Kafka** implementation can be plugged in later for multi-AZ OneUptime Cloud deployments without changing ingest handlers or self-hosted defaults.
2. **Control-Plane Background Jobs (`ou-jobs`):**
   - Build a **native PostgreSQL durable job queue** from Day 1 using `SELECT ... FOR UPDATE SKIP LOCKED`, `LISTEN`/`NOTIFY` for sub-millisecond worker wakeups, lease heartbeats + crash-recovery expiry reclamation, exponential backoff retries, a dead-letter table (`ou_job_dead_letters`), and a distributed cron lease table (`ou_cron_leases`).
   - Ship **zero BullMQ or Redis queue code** in the Rust codebase.
3. **Cache & Realtime Pub/Sub (`ou-cache`):**
   - Provide unified `Cache`, `DistributedLock`, and `PubSub` traits.
   - Default single-node implementation uses in-process `moka` + Tokio broadcast channels (**zero Valkey required**).
   - Multi-replica HA mode automatically activates the Valkey (`fred`) implementation whenever `REDIS_HOST` or `VALKEY_HOST` is configured.

## Consequences

### Positive

- Default self-hosted installs eliminate Valkey/Redis, BullMQ, Kafka, and NATS completely.
- Telemetry bursts stay flat in RAM because payloads spill to bounded CRC32-checked disk segments and flush in large compressed ClickHouse batches.
- Control-plane jobs become transactional with business state writes in PostgreSQL and survive restarts without Redis persistence tuning.

### Trade-Offs

- Single-node WAL durability relies on a persistent local volume mounted for `oneuptime`; ephemeral containers without a mounted volume lose un-flushed WAL segments if hard-killed before flush.
- Very high-throughput control-plane queues (>10k jobs/sec) require careful Postgres autovacuum tuning on `ou_jobs` (mitigated by keeping telemetry off `ou_jobs` and using batched WAL instead).

## Rollback & Escape Hatch

- **Cloud Multi-AZ Escape Hatch:** Because all telemetry writers target the `IngestBuffer` trait, enabling a replicated NATS JetStream or Kafka adapter for multi-AZ OneUptime Cloud requires only adding a feature-gated crate implementing `IngestBuffer`—no protocol or handler rewrite.
- **HA Cache Escape Hatch:** Setting `REDIS_HOST` / `VALKEY_HOST` immediately enables Valkey-backed distributed caching, locking, and pub/sub with no binary swap.
- **Backpressure Safety:** If ClickHouse is unreachable longer than the WAL budget allows, operators receive explicit `503`/`429` signals and Prometheus metrics instead of silent OOM crashes.

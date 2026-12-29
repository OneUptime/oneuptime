# ADR-007: Rows Go to ClickHouse as Lines of JSON, Not as RowBinary

- **Status:** Accepted
- **Date:** 2026-12-29
- **Tracking:** `#22013` (replaces a detail of ADR-002)

## Context

ADR-002 planned that the write-ahead log hands its rows to ClickHouse as `RowBinary`. What was built writes each row as a line of JSON: the log keeps the lines, compressed, and an insert is many of them in one body (`INSERT INTO LogItemV3 FORMAT JSONEachRow`).

A line repeats the names of its 25 to 51 columns, and ClickHouse has to parse it. `RowBinaryWithNamesAndTypes` says names and types once for the whole insert, and a number goes as its bytes. `#22013` proposed it for the tables with the most rows. What it would save was measured before anything was built:

- **The rows** are what the server makes of OTLP requests, 12,000 to an insert. The JSON is written by the server's own code, the binary rows by a writer made for the measurement.
- **The tables** are the real ones with their materialized views (`rust/crates/ou-db-ch/baseline/schema.sql`), in ClickHouse 26.7.
- **What is counted** is processor time, as the machine had other work: by the thread's own clock on the server, by `system.query_log` and `system.part_log` in ClickHouse. The formats took turns, nine times each, and all of it was done twice.

Seconds of a processor for a million rows: the middle of nine, with the least and the most.

|                                                                 |       Logs, JSON |           binary |      Spans, JSON |           binary | Data points, JSON |           binary |
| :-------------------------------------------------------------- | ---------------: | ---------------: | ---------------: | ---------------: | ----------------: | ---------------: |
| Bytes of a row                                                  |            2,373 |            1,764 |            3,017 |            1,967 |             2,377 |            1,564 |
| Bytes of a row, compressed                                      |              272 |              234 |              296 |              201 |               129 |               87 |
| Server: write the rows                                          |    8.9 (6.1–9.7) |    4.0 (2.9–4.3) |  10.8 (8.2–12.9) |    5.0 (3.7–5.6) |     9.2 (7.4–9.8) |    3.6 (2.6–4.5) |
| Server: compress them, once for the log and once for the insert |    4.6 (3.7–4.8) |    3.6 (3.1–3.8) |    5.4 (4.4–5.6) |    3.4 (3.1–3.7) |     2.8 (2.4–2.9) |    1.8 (1.5–2.1) |
| Server: read them from the log                                  |    3.5 (3.1–3.8) |    2.7 (2.4–3.1) |    4.1 (3.4–4.4) |    2.6 (2.2–2.8) |     2.4 (2.1–2.6) |    1.7 (1.6–1.8) |
| ClickHouse: the insert, with its views                          | 21.5 (18.4–22.6) | 16.0 (13.2–17.3) | 29.9 (26.0–34.4) | 21.1 (18.1–22.4) |  25.3 (24.0–28.4) | 19.2 (17.4–23.5) |
| ClickHouse: one merge of the rows                               |             10.5 |         the same |             13.7 |         the same |               8.8 |         the same |

The insert alone gets 22 to 31 percent cheaper. It is a small part of what a row costs, though. Before it, the server has decoded, scrubbed and enriched the row, and written the log. After it, ClickHouse merges the row again and again: 4.5 times when a table took 600 small inserts, 7.4 times when it took 5,000.

| Seconds of a processor for a million rows    |       Logs |      Spans | Data points |
| :------------------------------------------- | ---------: | ---------: | ----------: |
| Server, from the request to the insert       |         52 |         85 |          36 |
| ClickHouse: the insert, with its views       |         21 |         30 |          25 |
| ClickHouse: 4.5 to 7.4 merges                |   47 to 78 |  62 to 101 |    40 to 65 |
| **Saved by the binary format, of all of it** | **9–11 %** | **9–11 %** | **11–14 %** |
| Saved in ClickHouse alone                    |      6–8 % |     7–10 % |       7–9 % |

The other round of the measurement gave 6 to 8, 9 to 11 and 10 to 13 percent. JSON without the fields that are empty, a much smaller change, saved ClickHouse nothing to a tenth of the insert.

## Decision

1. **Rows stay lines of JSON**, in the log and in the inserts (`JSONEachRow`). `RowBinary` is no longer planned.
2. What the tenth would cost is more than it is worth:
   - **Exact types.** ClickHouse reads a number, a time or a text of a line into whatever type its column has. A binary row has to be of that very type, in 116 columns of three tables: a span's duration is a `UInt64` in the server and an `Int128` in the table, a count is unsigned here and signed there, times are texts here and `DateTime64(9)` there. An insert with one wrong type is refused, and its rows with it.
   - **Updates.** Two releases write into the same tables while an update rolls out, and the log holds what the older one wrote. A line fits a table that has gained, lost or changed a column. A binary row does not fit one whose type has changed.
   - **What else reads the rows.** They are sliced by partition, counted, halved until the one ClickHouse refuses is found, split by project, and read for a project's first telemetry and for its security data. All of these find the end of a row and its fields without knowing the table. In a binary row they would need its schema.
   - **Both for long.** Logs written by an earlier release, and the many tables with few rows, would stay JSON, so each of these steps would have to know both.

## When to look at it again

- When ClickHouse spends most of its time on inserts, not on merges and queries. Its own log says so: compare `ProfileEvents['UserTimeMicroseconds']` of the inserts in `system.query_log` with that of the merges in `system.part_log`.
- Then measure `Native` as well, which was not measured here. It holds columns instead of rows, as ClickHouse does, and would suit a log that is written by column.

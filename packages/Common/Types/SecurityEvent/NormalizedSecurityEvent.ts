import { JSONObject } from "../JSON";
import StartAndEndTime from "../Time/StartAndEndTime";
import OcsfSeverity from "./OcsfSeverity";
import SecurityEventRequestOutcome from "./SecurityEventRequestOutcome";

/*
 * The canonical, dialect-neutral shape every ingested security event is
 * normalized into before it becomes a SecurityEvent ClickHouse row.
 *
 * Normalizers (OCSF, Google SecOps UDM, SecOps detection alerts, generic
 * JSON) each produce this; the ingest service maps it 1:1 onto table
 * columns. Keep this flat — nested source payloads are flattened into
 * `attributes` so arbitrary fields stay queryable without schema changes.
 */
export default interface NormalizedSecurityEvent {
  /*
   * Event time from the source payload; "now" when the source carries no
   * usable timestamp (sourceTimeOrNow, which says so in storedTimeRange).
   */
  time: Date;

  /*
   * Source-assigned unique id for the event (OCSF metadata.uid, UDM
   * metadata.id). Empty string when the source has none — ingest then
   * derives a content hash so repeated deliveries stay deduplicatable.
   */
  eventUid: string;

  /*
   * Other ids the same record may already be stored under, by another way
   * that reads it or by an older reading of it: an Azure Activity Log
   * record read from the REST API was stored by its eventDataId before its
   * id was made of what both of its shapes say (#10032), and each change
   * of a Microsoft Entra ID risky user's risk by the user's id alone
   * before its id said when the risk changed (#12484) - an id every change
   * shared, so a copy under it is this record's only at this record's
   * time. Only ever looked up, before the record is stored
   * (SecurityEventStoreOnce): never a column of its own.
   */
  eventUidAliases?: Array<string> | undefined;

  /*
   * Where a copy of the same record stored before can have its time, when
   * that may not be `time`. Absent when `time` is the record's own, the
   * same each time it is read: the duplicate check (SecurityEventDedupe)
   * then reads the project's events around `time` alone, not everything
   * the project keeps. Only ever looked up, before the record is stored:
   * never a column of its own.
   *
   *   - null: anywhere. The source gave no time, and `time` is when
   *     OneUptime read the record (sourceTimeOrNow), or only one it moves
   *     as the record changes (UpdatedAt, lastModifiedTimeUtc).
   *   - from the record's own time to when it was read: `time` is when
   *     OneUptime stored it, the record's own time kept beside it (Cloud
   *     audit logs, Data Security), so an earlier read stored its copy
   *     with that read's time.
   */
  storedTimeRange?: StartAndEndTime | null | undefined;

  categoryUid: number;
  categoryName: string;
  classUid: number;
  className: string;

  activityName: string;

  severityId: number;
  severityName: OcsfSeverity;

  /*
   * Outcome/status of the activity: Success, Failure, Blocked, Allowed, ...
   * Empty string when the source does not say.
   */
  statusName: string;

  /*
   * Human-readable one-line summary of the event.
   */
  message: string;

  vendorName: string;
  productName: string;

  /*
   * Detection rule provenance, when the event is a finding.
   */
  ruleId: string;
  ruleName: string;

  /*
   * MITRE ATT&CK references, e.g. tactics ["TA0006"], techniques ["T1110"].
   */
  mitreTactics: Array<string>;
  mitreTechniques: Array<string>;

  /*
   * Actor side of the event.
   */
  principalUser: string;
  principalHost: string;
  principalIp: string;
  principalProcess: string;

  /*
   * The process the event is about, and its parent - what Sigma's Image,
   * CommandLine, ParentImage and ParentCommandLine read. In Process
   * Activity that is the process that was started (or ended, or opened)
   * and the process that started it; in any other event it is the process
   * that acted (made the connection, wrote the file). Name is the file
   * name (powershell.exe), path the executable's full path. Empty when the
   * source does not say.
   */
  processName: string;
  processPath: string;
  processCommandLine: string;
  parentProcessName: string;
  parentProcessPath: string;
  parentProcessCommandLine: string;

  /*
   * Target side of the event.
   */
  targetUser: string;
  targetHost: string;
  targetIp: string;
  targetPort: number;
  targetResource: string;

  /*
   * Every extracted observable value (users, hostnames, IPs, hashes,
   * domains) in one array — powers "all events mentioning X" queries and
   * the entity-neighborhood graph via a single bloom-indexed column.
   */
  observables: Array<string>;

  /*
   * The full source payload, flattened to dot-notation keys with string
   * values.
   */
  attributes: JSONObject;

  /*
   * The request the event happened in, when the source carries its trace
   * context: a log line written inside a traced request, an event sent with
   * a W3C trace id. What links the event to its trace, its spans, the
   * exception it threw and the session it was part of. Absent (or empty)
   * when the source says nothing - every writer that predates them.
   */
  traceId?: string | undefined;
  spanId?: string | undefined;
  sessionId?: string | undefined;

  /*
   * How far that request got, as its trace shows
   * (Types/SecurityEvent/SecurityEventRequestOutcome). Absent when nobody
   * followed it.
   */
  requestOutcome?: SecurityEventRequestOutcome | undefined;
}

import MonitorStatusChangeFollowUp from "Common/Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import IncomingRequestLatestPayloadStore from "../FeatureSet/Telemetry/Utils/IncomingRequestLatestPayloadStore";
import IncomingRequestPendingStore from "../FeatureSet/Telemetry/Utils/IncomingRequestPendingStore";
import NetworkDevicePollLatestStore from "../FeatureSet/Telemetry/Utils/NetworkDevicePollLatestStore";
import SessionReplayChunkStore from "../FeatureSet/Telemetry/Utils/SessionReplayChunkStore";
import SnmpTrapPendingStore from "../FeatureSet/Telemetry/Utils/SnmpTrapPendingStore";
import TelemetryBodyStore from "../FeatureSet/Telemetry/Utils/TelemetryBodyStore";

/*
 * The keys a queued job reads: every store that keeps its data on the queue
 * Valkey when that is separate (JobDataRedis). The queue hand-over
 * (QueueHandover) copies them from the cache Valkey before it moves the jobs
 * that read them. A new store whose keys a queued job reads belongs here.
 *
 * The small ones first: a pass copies at most so many keys, and these have
 * no other place to be read from, where a body not moved yet is still read
 * from the cache Valkey (TelemetryBodyStore.readBody).
 */
export const QUEUE_JOB_DATA_KEY_PREFIXES: ReadonlyArray<string> = [
  ...IncomingRequestPendingStore.KEY_PREFIXES,
  ...IncomingRequestLatestPayloadStore.KEY_PREFIXES,
  ...SnmpTrapPendingStore.KEY_PREFIXES,
  ...NetworkDevicePollLatestStore.KEY_PREFIXES,
  ...MonitorStatusChangeFollowUp.KEY_PREFIXES,
  ...SessionReplayChunkStore.KEY_PREFIXES,
  ...TelemetryBodyStore.KEY_PREFIXES,
];

import { randomUUID } from "crypto";

/*
 * THIS PROBE PROCESS, AMONG ITS PROBE'S REPLICAS: an ID made the first time
 * it is asked for, and kept for as long as the process runs. A probe's
 * replicas share its ID and its key, so OneUptime tells their reports apart
 * by this one (probeInstanceId): each replica's SNMP trap receiver sees only
 * the traps that reach it, and OneUptime keeps them together
 * (Common/Server/Utils/Monitor/SnmpTrapReceiverReplicaReports). A process
 * that restarts is a new replica: what the old one saw went with its memory.
 */
let instanceId: string | null = null;

export default class ProbeInstance {
  public static getId(): string {
    if (!instanceId) {
      instanceId = randomUUID();
    }

    return instanceId;
  }
}

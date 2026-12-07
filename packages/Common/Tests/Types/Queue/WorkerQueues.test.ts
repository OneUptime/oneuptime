import {
  CRITICAL_WORKER_APP_ROLE,
  CRITICAL_WORKER_QUEUES,
  WORKER_QUEUES_ALL_BUT_CRITICAL,
  WorkerQueuesSetting,
  isCriticalWorkerRole,
  readCriticalWorkerQueues,
  readWorkerQueues,
} from "../../../Types/Queue/WorkerQueues";
import { describe, expect, test } from "@jest/globals";

/*
 * WHICH QUEUES A SERVER TAKES JOBS FROM (WORKER_QUEUES, #12914).
 *
 * Paging and the probes' results ran in the same processes as the bulk
 * telemetry, so a telemetry flood opened incidents and sent pages late.
 * WORKER_QUEUES names the queues a process takes jobs from; with nothing
 * set, a process takes every queue, as before, and a critical worker the
 * critical queues.
 */

// Every queue, as QueueName lists them.
const ALL_QUEUES: ReadonlyArray<string> = [
  "Workflow",
  "Worker",
  "WorkerCritical",
  "WorkerNotifications",
  "Telemetry",
  "MonitorIngest",
  "TelemetryMonitorEvaluation",
  "SessionReplay",
  "Runbook",
  "MarketingEvent",
  "AIInvestigation",
  "RecordCreatedFollowUp",
  "AuditLogWrite",
];

function read(value: string | undefined, role?: string): WorkerQueuesSetting {
  return readWorkerQueues({
    value: value,
    role: role,
    allQueues: ALL_QUEUES,
  });
}

describe("WORKER_QUEUES", () => {
  test("unset, a process takes every queue, as before", () => {
    for (const value of [undefined, "", "  ", ",", " , "]) {
      expect(read(value)).toEqual({
        queues: [...ALL_QUEUES],
        leftOut: [],
        unknown: [],
        isSet: false,
        leftToCriticalWorkers: [],
      });
    }

    expect(read(undefined, "worker").queues).toEqual([...ALL_QUEUES]);
    expect(read(undefined, "all").queues).toEqual([...ALL_QUEUES]);
  });

  test("unset on a critical worker, the critical queues alone - not subscriber notifications", () => {
    const setting: WorkerQueuesSetting = read(
      undefined,
      CRITICAL_WORKER_APP_ROLE,
    );

    expect(setting.queues).toEqual([
      "WorkerCritical",
      "MonitorIngest",
      "TelemetryMonitorEvaluation",
      "RecordCreatedFollowUp",
    ]);
    expect(setting.leftOut).toContain("Telemetry");
    expect(setting.leftOut).toContain("WorkerNotifications");
    expect(setting.isSet).toBe(false);

    // The role is read as APP_ROLE is: trimmed, in any case.
    expect(read("", " Critical-Worker ").queues).toEqual(setting.queues);
  });

  test("the critical queues are the ones the issue names, and each is a queue", () => {
    expect([...CRITICAL_WORKER_QUEUES].sort()).toEqual(
      [
        "MonitorIngest",
        "RecordCreatedFollowUp",
        "TelemetryMonitorEvaluation",
        "WorkerCritical",
      ].sort(),
    );

    for (const queue of CRITICAL_WORKER_QUEUES) {
      expect(ALL_QUEUES).toContain(queue);
    }
  });

  test("a list of queue names takes those alone, in any case and with spaces", () => {
    const setting: WorkerQueuesSetting = read(" telemetry , SessionReplay ");

    expect(setting.queues).toEqual(["Telemetry", "SessionReplay"]);
    expect(setting.leftOut).toContain("WorkerCritical");
    expect(setting.leftOut).toHaveLength(ALL_QUEUES.length - 2);
    expect(setting.isSet).toBe(true);
    expect(setting.unknown).toEqual([]);
  });

  test("WORKER_QUEUES=Telemetry takes no critical queue (acceptance criterion)", () => {
    const setting: WorkerQueuesSetting = read("Telemetry");

    expect(setting.queues).toEqual(["Telemetry"]);

    for (const queue of CRITICAL_WORKER_QUEUES) {
      expect(setting.queues).not.toContain(queue);
    }

    // It leaves nothing to critical workers that it can tell of.
    expect(setting.leftToCriticalWorkers).toEqual([]);
  });

  test('"-critical" takes every queue but the critical ones, and leaves them to the critical workers', () => {
    const setting: WorkerQueuesSetting = read(WORKER_QUEUES_ALL_BUT_CRITICAL);

    expect(setting.queues).toEqual(
      ALL_QUEUES.filter((queue: string): boolean => {
        return !CRITICAL_WORKER_QUEUES.includes(queue);
      }),
    );
    expect(setting.queues).toContain("WorkerNotifications");
    expect(setting.queues).toContain("Telemetry");
    expect(setting.leftOut).toEqual([
      "WorkerCritical",
      "MonitorIngest",
      "TelemetryMonitorEvaluation",
      "RecordCreatedFollowUp",
    ]);
    expect(setting.leftToCriticalWorkers).toEqual(setting.leftOut);
  });

  test('"-critical" takes a queue a later release adds, which a list of names would leave unworked', () => {
    const withNewQueue: ReadonlyArray<string> = [...ALL_QUEUES, "NewQueue"];

    expect(
      readWorkerQueues({
        value: WORKER_QUEUES_ALL_BUT_CRITICAL,
        role: "worker",
        allQueues: withNewQueue,
      }).queues,
    ).toContain("NewQueue");
  });

  test('"all", "critical" and exclusions combine', () => {
    expect(read("all").queues).toEqual([...ALL_QUEUES]);
    expect(read("all").isSet).toBe(true);
    expect(read("CRITICAL").queues).toEqual([
      "WorkerCritical",
      "MonitorIngest",
      "TelemetryMonitorEvaluation",
      "RecordCreatedFollowUp",
    ]);
    expect(read("critical,-RecordCreatedFollowUp").queues).toEqual([
      "WorkerCritical",
      "MonitorIngest",
      "TelemetryMonitorEvaluation",
    ]);
    expect(read("all,-Telemetry,- SessionReplay").leftOut).toEqual([
      "Telemetry",
      "SessionReplay",
    ]);
  });

  test("exclusions alone start from the role's queues", () => {
    expect(read("-Telemetry", "worker").queues).toHaveLength(
      ALL_QUEUES.length - 1,
    );
    expect(read("-MonitorIngest", CRITICAL_WORKER_APP_ROLE).queues).toEqual([
      "WorkerCritical",
      "TelemetryMonitorEvaluation",
      "RecordCreatedFollowUp",
    ]);
  });

  test("an entry that names no queue is left out and reported, and never stops the process", () => {
    const setting: WorkerQueuesSetting = read("Telemetry,Telemtry,-Nope");

    expect(setting.queues).toEqual(["Telemetry"]);
    expect(setting.unknown).toEqual(["Telemtry", "-Nope"]);
  });

  test("a setting that names nothing known is the role's, as unset", () => {
    expect(read("Telemtry").queues).toEqual([...ALL_QUEUES]);
    expect(read("Telemtry").isSet).toBe(false);
    expect(read("Telemtry").unknown).toEqual(["Telemtry"]);
    expect(read("-", CRITICAL_WORKER_APP_ROLE).queues).toEqual(
      read(undefined, CRITICAL_WORKER_APP_ROLE).queues,
    );
  });
});

describe("the critical queues an install leaves to critical workers", () => {
  test("a critical worker: the queues it takes", () => {
    expect(
      readCriticalWorkerQueues({
        value: undefined,
        role: CRITICAL_WORKER_APP_ROLE,
        allQueues: ALL_QUEUES,
      }),
    ).toEqual([
      "WorkerCritical",
      "MonitorIngest",
      "TelemetryMonitorEvaluation",
      "RecordCreatedFollowUp",
    ]);
  });

  test('another process: those its WORKER_QUEUES leaves to them ("-critical"), none otherwise', () => {
    const of: (value: string | undefined) => Array<string> = (
      value: string | undefined,
    ): Array<string> => {
      return readCriticalWorkerQueues({
        value: value,
        role: "worker",
        allQueues: ALL_QUEUES,
      });
    };

    expect(of("-critical")).toEqual([...CRITICAL_WORKER_QUEUES]);
    expect(of("-WorkerCritical")).toEqual(["WorkerCritical"]);
    expect(of(undefined)).toEqual([]);
    expect(of("Telemetry")).toEqual([]);
    expect(of("-Telemetry")).toEqual([]);
  });

  test("isCriticalWorkerRole reads APP_ROLE as the server does", () => {
    expect(isCriticalWorkerRole("critical-worker")).toBe(true);
    expect(isCriticalWorkerRole(" CRITICAL-WORKER")).toBe(true);
    expect(isCriticalWorkerRole("worker")).toBe(false);
    expect(isCriticalWorkerRole(undefined)).toBe(false);
  });
});

import { jest } from "@jest/globals";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import { JSONObject } from "Common/Types/JSON";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ProbeSyntheticClaimLimit, {
  PROBE_SYNTHETIC_LIMIT_FIELD,
} from "Common/Types/Probe/ProbeSyntheticClaimLimit";
import API from "Common/Utils/API";
import MonitorUtil from "../../Utils/Monitors/Monitor";

/*
 * A STAND-IN FOR /monitor/list AND THE CLAIM BEHIND IT (#12299), for tests
 * of how the probe asks for its monitors and runs them.
 *
 * It hands out monitors as MonitorProbeService.claimMonitorProbesForProbing
 * does: the longest due first, up to the limit asked for. As a server from
 * #12299 on (holdsSyntheticLimit), it hands out no more synthetic monitors
 * than the room the probe sent, leaves the rest due, and answers with the
 * header that says so. As a server from before #12299, it hands them out
 * whatever room was sent, and sends no header.
 *
 * Every check the probe runs is recorded. A synthetic check runs until the
 * test finishes it (finishSyntheticChecks), like a slow browser check; any
 * other check finishes at once.
 */

export interface DueMonitor {
  id: string;
  monitorType: MonitorType;
  dueAt: number;
}

export interface MonitorListAsk {
  limit: number;
  syntheticLimit: number | undefined;
}

const PROJECT_ID: string = "99999999-0000-4000-8000-000000000000";

// Lets every promise chain started so far run to where it waits.
export async function flushEventLoop(): Promise<void> {
  for (let i: number = 0; i < 8; i++) {
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }
}

// A monitor id, the same for the same prefix and index.
export function monitorIdOf(prefix: number, index: number): string {
  return `${String(prefix).padStart(8, "0")}-0000-4000-8000-${String(index).padStart(12, "0")}`;
}

export default class FakeMonitorClaimServer {
  // The monitors due, in the claim's order.
  public due: Array<DueMonitor> = [];
  public readonly asks: Array<MonitorListAsk> = [];
  public readonly handedOut: Array<DueMonitor> = [];
  // The monitors checked, in the order their checks began.
  public readonly checked: Array<string> = [];
  public holdsSyntheticLimit: boolean = true;
  // Holds back the answer to ask number `askNumber` (1 for the first) until it resolves.
  public answerDelay: ((askNumber: number) => Promise<void>) | null = null;
  public failNextFetch: boolean = false;
  public syntheticRunning: number = 0;
  public syntheticPeak: number = 0;
  private readonly heldSynthetic: Array<() => void> = [];

  // Stands in for API.fetch and MonitorUtil.probeMonitor (restored by jest.restoreAllMocks).
  public install(): void {
    jest.spyOn(API, "fetch").mockImplementation((async (options: {
      data?: JSONObject;
    }): Promise<unknown> => {
      return this.answer(options.data || {});
    }) as never);

    jest
      .spyOn(MonitorUtil, "probeMonitor")
      .mockImplementation(async (monitor: Monitor): Promise<void> => {
        await this.check(monitor);
      });
  }

  // Adds `count` monitors of a type, due at `dueAt` (or in turn), and says their ids.
  public addDue(data: {
    count: number;
    monitorType: MonitorType;
    prefix: number;
    dueAt?: number;
  }): Array<string> {
    const ids: Array<string> = [];

    for (let index: number = 0; index < data.count; index++) {
      const id: string = monitorIdOf(data.prefix, index);
      ids.push(id);
      this.due.push({
        id,
        monitorType: data.monitorType,
        dueAt: data.dueAt ?? index,
      });
    }

    this.sortDue();

    return ids;
  }

  // Makes each of these monitors due at `dueAt`, unless it is due already.
  public makeDue(data: {
    ids: Array<string>;
    monitorType: MonitorType;
    dueAt: number;
  }): void {
    const dueIds: Set<string> = new Set<string>(
      this.due.map((monitor: DueMonitor) => {
        return monitor.id;
      }),
    );

    for (const id of data.ids) {
      if (!dueIds.has(id)) {
        this.due.push({ id, monitorType: data.monitorType, dueAt: data.dueAt });
      }
    }

    this.sortDue();
  }

  public syntheticHandedOut(): Array<DueMonitor> {
    return this.handedOut.filter((monitor: DueMonitor) => {
      return monitor.monitorType === MonitorType.SyntheticMonitor;
    });
  }

  // Synthetic checks running now, waiting for the test to finish them.
  public getRunningSyntheticCount(): number {
    return this.heldSynthetic.length;
  }

  // Finishes up to `count` running synthetic checks, the longest running first.
  public async finishSyntheticChecks(count: number): Promise<void> {
    for (let i: number = 0; i < count && this.heldSynthetic.length > 0; i++) {
      this.heldSynthetic.shift()!();
      await flushEventLoop();
    }
  }

  // Finishes every synthetic check, those that start meanwhile too.
  public async finishAllSyntheticChecks(): Promise<void> {
    while (this.heldSynthetic.length > 0) {
      await this.finishSyntheticChecks(this.heldSynthetic.length);
    }
  }

  private sortDue(): void {
    this.due.sort((a: DueMonitor, b: DueMonitor) => {
      return a.dueAt - b.dueAt;
    });
  }

  private async answer(data: JSONObject): Promise<unknown> {
    const limit: number = Number(data["limit"] || 10);
    const syntheticLimit: number | undefined =
      ProbeSyntheticClaimLimit.readFromRequest(
        data[PROBE_SYNTHETIC_LIMIT_FIELD],
      );

    this.asks.push({ limit, syntheticLimit });

    if (this.answerDelay) {
      await this.answerDelay(this.asks.length);
    }

    if (this.failNextFetch) {
      this.failNextFetch = false;
      throw new Error("the server went away");
    }

    const honoured: number | undefined = this.holdsSyntheticLimit
      ? syntheticLimit
      : undefined;
    const batch: Array<DueMonitor> = [];
    let synthetic: number = 0;

    for (const monitor of this.due) {
      if (batch.length >= limit) {
        break;
      }

      if (monitor.monitorType === MonitorType.SyntheticMonitor) {
        if (honoured !== undefined && synthetic >= honoured) {
          continue;
        }
        synthetic++;
      }

      batch.push(monitor);
    }

    this.due = this.due.filter((monitor: DueMonitor) => {
      return !batch.includes(monitor);
    });
    this.handedOut.push(...batch);

    return {
      data: batch.map((monitor: DueMonitor): JSONObject => {
        return {
          _id: monitor.id,
          monitorType: monitor.monitorType,
          projectId: PROJECT_ID,
        };
      }),
      headers:
        honoured !== undefined
          ? ProbeSyntheticClaimLimit.buildAppliedHeader(honoured)
          : {},
    };
  }

  private async check(monitor: Monitor): Promise<void> {
    this.checked.push(monitor.id!.toString());

    if (monitor.monitorType !== MonitorType.SyntheticMonitor) {
      return;
    }

    this.syntheticRunning++;
    this.syntheticPeak = Math.max(this.syntheticPeak, this.syntheticRunning);

    try {
      await new Promise<void>((resolve: () => void) => {
        this.heldSynthetic.push(resolve);
      });
    } finally {
      this.syntheticRunning--;
    }
  }
}

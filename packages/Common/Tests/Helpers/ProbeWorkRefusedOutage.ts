import { jest } from "@jest/globals";
import { EventEmitter } from "events";
import ProbeSchedulingMiddleware, {
  ProbeSchedulingMiddlewareFunction,
} from "../../../App/FeatureSet/Telemetry/Middleware/ProbeScheduling";
import Monitor from "../../Models/DatabaseModels/Monitor";
import Probe from "../../Models/DatabaseModels/Probe";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../Server/Utils/Express";
import { KeyedConcurrencyRelease } from "../../Server/Utils/KeyedConcurrencyLimiter";
import {
  ProbeSchedulingFleetClient,
  ProbeSchedulingFleetMetrics,
} from "../../Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import {
  PROBE_SCHEDULING_MAX_WAIT_MS,
  ProbeSchedulingLimiter,
  monitorTestLaneLimits,
  probeSchedulingLimits,
} from "../../Server/Utils/Probe/ProbeSchedulingLimiter";
import { ProbeSchedulingMetrics } from "../../Server/Utils/Probe/ProbeSchedulingMetrics";
import { ProbeSchedulingReconnect } from "../../Server/Utils/Probe/ProbeSchedulingReconnect";
import Response from "../../Server/Utils/Response";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import { ProbeWorkRefusals } from "../../Types/Probe/ProbeWorkRefusals";

/*
 * THE 27 NOVEMBER 2026 OUTAGE, SIMULATED (OneUptime issues #11322, #11323
 * and #11543).
 *
 * From 04:09:46 to 16:24 UTC every App replica of OneUptime Cloud answered
 * every probe's request for work busy: each replica's probe scheduling
 * limit had lost its slots (#11292), each taken by a request whose
 * answer's "finish" and "close" were missed, and none given back until the
 * replicas were restarted. A probe that does not read a 429 as busy - every
 * probe older than its capability - was answered with the endpoint's empty
 * list, and saw nothing due.
 *
 * This puts that together from the real pieces:
 *
 *   - App replicas, each with a probe scheduling limit of its own
 *     (ProbeSchedulingLimiter, with the work lane's real limits) and its
 *     own metrics, whose slots can be lost and given back;
 *   - probes asking for their work through the middleware every probe
 *     scheduling route runs (ProbeSchedulingMiddleware.limit), answered
 *     busy with /monitor/list's own empty answer (Response.
 *     sendEntityArrayResponse of no monitors), or handed their work;
 *   - each replica's view written to one Valkey hash, here in memory
 *     (ProbeSchedulingFleetMetrics);
 *   - a replica that reads every view, as the Workers job, the API's
 *     routes and OneUptime Health read them (readWorkRefusals).
 *
 * The clock is jest's: a test that uses this fakes timers (setImmediate
 * and nextTick left real) and moves the clock only through runMinute.
 */

// When the outage began.
export const OUTAGE_BEGAN_AT: number = Date.parse("2026-11-27T04:09:46.000Z");

// When the replicas were restarted, and handed out work again.
export const REPLICAS_RESTARTED_AT: number = Date.parse(
  "2026-11-27T16:24:00.000Z",
);

export const MINUTE_MS: number = 60 * 1000;

// A replica's work slots: the lanes' real limits around them.
const REPLICA_SLOTS: number = 2;

// Each probe's requests for work in a minute: its monitors, and its devices.
const REQUESTS_A_MINUTE: number = 3;

// What a probe was answered.
export enum ProbeAnswer {
  // Handed its work: the route's handler ran.
  HandedWork = "handed work",
  // Answered busy with /monitor/list's empty list: nothing due, it reads.
  EmptyList = "empty list",
}

export interface MinuteOfAnswers {
  counts: Record<ProbeAnswer, number>;
  // The probes handed their work at least once in the minute.
  probesHandedWork: Set<string>;
}

// An in-memory hash, as the Valkey client answers.
export class FakeValkey implements ProbeSchedulingFleetClient {
  public readonly hashes: Map<string, Map<string, string>> = new Map<
    string,
    Map<string, string>
  >();

  private hash(key: string): Map<string, string> {
    let hash: Map<string, string> | undefined = this.hashes.get(key);

    if (!hash) {
      hash = new Map<string, string>();
      this.hashes.set(key, hash);
    }

    return hash;
  }

  public async hset(
    key: string,
    field: string,
    value: string,
  ): Promise<number> {
    this.hash(key).set(field, value);
    return 1;
  }

  public async hgetall(key: string): Promise<Record<string, string>> {
    return Object.fromEntries(this.hash(key).entries());
  }

  public async hdel(key: string, ...fields: Array<string>): Promise<number> {
    for (const field of fields) {
      this.hash(key).delete(field);
    }

    return fields.length;
  }

  public async expire(): Promise<number> {
    return 1;
  }
}

// A request's answer, as Express's response emits it.
class FakeAnswer extends EventEmitter {
  public statusCode: number = 200;
  public headers: Record<string, string> = {};
  public body: unknown = undefined;
  public writableFinished: boolean = false;
  public destroyed: boolean = false;
  public closed: boolean = false;
  public headersSent: boolean = false;

  public status(code: number): this {
    this.statusCode = code;
    return this;
  }

  public setHeader(name: string, value: string): this {
    this.headers[name] = value;
    return this;
  }

  public send(body: unknown): this {
    this.body = body;
    this.headersSent = true;
    this.writableFinished = true;
    this.emit("finish");
    this.destroyed = true;
    this.closed = true;
    this.emit("close");
    return this;
  }
}

/*
 * A turn of the event loop: setImmediate's, or, where a test runs in a
 * browser's environment that has none, the next tick's.
 */
const nextTurn: () => Promise<void> = (): Promise<void> => {
  return new Promise<void>((resolve: () => void) => {
    if (typeof setImmediate === "function") {
      setImmediate(resolve);
      return;
    }

    process.nextTick(resolve);
  });
};

// Lets what the clock's last step settled run.
export async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 3; turn++) {
    for (let microtask: number = 0; microtask < 20; microtask++) {
      await Promise.resolve();
    }

    await nextTurn();
  }
}

export class SimulatedAppReplica {
  public readonly limiter: ProbeSchedulingLimiter;
  public readonly metrics: ProbeSchedulingMetrics;
  public readonly fleet: ProbeSchedulingFleetMetrics;
  private readonly limit: ProbeSchedulingMiddlewareFunction;
  private readonly lostSlots: Array<KeyedConcurrencyRelease> = [];

  public constructor(
    public readonly name: string,
    valkey: FakeValkey,
  ) {
    const now: () => number = (): number => {
      return Date.now();
    };

    this.metrics = new ProbeSchedulingMetrics({ replica: name, now: now });
    this.limiter = new ProbeSchedulingLimiter(
      probeSchedulingLimits(REPLICA_SLOTS),
      monitorTestLaneLimits(1),
      this.metrics,
    );
    this.fleet = new ProbeSchedulingFleetMetrics(
      this.metrics,
      (): ProbeSchedulingFleetClient => {
        return valkey;
      },
      now,
    );
    // /monitor/list's answer when it has nothing to hand out.
    this.limit = ProbeSchedulingMiddleware.limit(
      (req: ExpressRequest, res: ExpressResponse): void => {
        return Response.sendEntityArrayResponse(
          req,
          res,
          [],
          new PositiveNumber(0),
          Monitor,
        );
      },
      {
        limiter: this.limiter,
        metrics: this.metrics,
        reconnect: new ProbeSchedulingReconnect(),
      },
    );
  }

  public isRefusing(): boolean {
    return this.lostSlots.length > 0;
  }

  /*
   * Its work slots lost, as on 27 November 2026: each taken by a request
   * whose answer never went, and never given back.
   */
  public async loseItsSlots(): Promise<void> {
    while (this.limiter.runningCount() < this.limiter.limits.maxRunning) {
      this.lostSlots.push(
        await this.limiter.acquire(
          `a request never answered ${this.lostSlots.length}`,
        ),
      );
    }
  }

  // Its slots come back, as the hold limit (#11292) or a restart gives them.
  public getsItsSlotsBack(): void {
    for (const release of this.lostSlots.splice(0)) {
      release();
    }
  }

  /*
   * One request of a probe that does not read a 429, for its work, as
   * /monitor/list runs it. Resolves with what it was answered: once a slot
   * is free, its handler hands the probe its work; once the lane's wait has
   * passed on the clock, it is answered busy with the empty list.
   */
  public ask(probeId: ObjectID): Promise<ProbeAnswer> {
    const req: ExpressRequest = {
      body: {},
      query: {},
      originalUrl: "/monitor/list",
      probe: new Probe(probeId),
    } as unknown as ExpressRequest;
    const answer: FakeAnswer = new FakeAnswer();
    const res: ExpressResponse = answer as unknown as ExpressResponse;

    return new Promise<ProbeAnswer>((resolve: (value: ProbeAnswer) => void) => {
      answer.once("finish", (): void => {
        resolve(
          answer.statusCode === 200 &&
            (answer.body as { handedWork?: boolean })?.handedWork === true
            ? ProbeAnswer.HandedWork
            : ProbeAnswer.EmptyList,
        );
      });

      // The route's handler: the probe is handed its work.
      const handler: NextFunction = ((): void => {
        answer.status(200).send({ handedWork: true });
      }) as unknown as NextFunction;

      void this.limit(req, res, handler);
    });
  }
}

export class SimulatedOutage {
  public readonly valkey: FakeValkey = new FakeValkey();
  public readonly replicas: Array<SimulatedAppReplica>;
  // The process the readers run in: the Workers job, the API, Health.
  public readonly reader: SimulatedAppReplica;
  public readonly probeIds: Array<ObjectID>;

  public constructor(data: { replicas: Array<string>; probes: number }) {
    this.replicas = data.replicas.map((name: string): SimulatedAppReplica => {
      return new SimulatedAppReplica(name, this.valkey);
    });
    this.reader = new SimulatedAppReplica(
      "oneuptime-app-workers:1",
      this.valkey,
    );
    this.probeIds = Array.from({ length: data.probes }, (): ObjectID => {
      return ObjectID.generate();
    });
  }

  // A replica restarted: a new process of a new name, that has lost nothing.
  public restart(index: number, name: string): void {
    this.replicas[index] = new SimulatedAppReplica(name, this.valkey);
  }

  /*
   * One minute of the probes' requests for work, from the clock's start of
   * the minute: each probe asks REQUESTS_A_MINUTE times, spread over the
   * minute's first 45 s, its requests going round the replicas as its
   * connections spread over the pods. The clock then runs to the next
   * minute. Says what the probes were answered.
   */
  public async runMinute(): Promise<MinuteOfAnswers> {
    const answers: Array<Promise<{ probeId: string; answer: ProbeAnswer }>> =
      [];
    const total: number = this.probeIds.length * REQUESTS_A_MINUTE;
    const stepMs: number = Math.floor((45 * 1000) / total);
    const minuteEnd: number =
      (Math.floor(Date.now() / MINUTE_MS) + 1) * MINUTE_MS;

    for (let request: number = 0; request < total; request++) {
      const probeId: ObjectID = this.probeIds[request % this.probeIds.length]!;
      const replica: SimulatedAppReplica =
        this.replicas[request % this.replicas.length]!;

      answers.push(
        replica.ask(probeId).then((answer: ProbeAnswer) => {
          return { probeId: probeId.toString(), answer: answer };
        }),
      );
      await settle();
      jest.advanceTimersByTime(stepMs);
      await settle();
    }

    // The lane's wait passes for the last of them, and the minute ends.
    jest.advanceTimersByTime(
      Math.max(PROBE_SCHEDULING_MAX_WAIT_MS + 1, minuteEnd - Date.now()),
    );
    await settle();

    if (Date.now() < minuteEnd) {
      jest.advanceTimersByTime(minuteEnd - Date.now());
      await settle();
    }

    const minute: MinuteOfAnswers = {
      counts: { [ProbeAnswer.HandedWork]: 0, [ProbeAnswer.EmptyList]: 0 },
      probesHandedWork: new Set<string>(),
    };

    for (const asked of await Promise.all(answers)) {
      minute.counts[asked.answer]++;

      if (asked.answer === ProbeAnswer.HandedWork) {
        minute.probesHandedWork.add(asked.probeId);
      }
    }

    return minute;
  }

  // Every replica writes its view, as each does every 10 s.
  public async publish(): Promise<void> {
    for (const replica of this.replicas) {
      await replica.fleet.publish();
    }
  }

  // What a reader reads of every replica, with the views just written.
  public async readWorkRefusals(): Promise<ProbeWorkRefusals | null> {
    await this.publish();
    return await this.reader.fleet.readWorkRefusals();
  }
}

import Dictionary from "../../../../../Types/Dictionary";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../../Server/Utils/DataSource/HttpFetch";
import { JSONObject } from "../../../../../Types/JSON";

/*
 * A FAKE CROWDSEC LOCAL API'S DECISION STREAM, as v1.8.2 serves it to a
 * bouncer (#11521). Written from CrowdSec's own code, so a feed is tested
 * against what LAPI does, not against what OneUptime expects of it:
 *
 *   pkg/apiserver/middlewares/v1/api_key.go
 *     a key LAPI does not know is refused 403 {"message":"access forbidden"};
 *     HEAD answers 200 and moves no bouncer on.
 *   pkg/apiserver/controllers/v1/decisions.go (StreamDecision)
 *     scopes default to "ip,range"; startup=true, or a cursor past the
 *     newest decision (a restored database), starts from nothing; "new" is
 *     every decision in force with an id past the bouncer's cursor, and
 *     "deleted" every decision that ended - since the bouncer's last pull,
 *     less 2 seconds, for a delta. The bouncer's cursor (the newest id when
 *     the answer began) and last pull move on only once the whole answer
 *     was written. Lists are written as [] when empty.
 *   pkg/database/decisions.go, decisionfilter.go
 *     a decision in simulation is left out unless asked for; unless
 *     dedup=false, a decision is left out where another of the same value,
 *     type and scope lasts longer (whatever its scenario); scenarios_not_-
 *     containing leaves out every scenario holding any of its words, in any
 *     case; origins keeps those named; everything is ordered by id.
 *   FormatDecisions
 *     each decision as {id, duration, scenario, scope, value, type, origin,
 *     uuid}, its duration what it has left, rounded to a second, as Go
 *     writes one ("3h59m58s", "-1m2s", "0s").
 *
 * An older LAPI (1.6 and before) is one setting away: it writes an empty
 * list as null, and one that ignores dedup and scenarios_not_containing
 * sends every decision.
 */

export interface FakeDecision {
  id: number;
  // When it ends, in milliseconds.
  until: number;
  scenario: string;
  scope: string;
  value: string;
  type: string;
  origin: string;
  uuid: string;
  simulated: boolean;
}

interface FakeBouncer {
  name: string;
  // The newest decision id when its last answer began.
  streamCursor: number;
  lastPull: number | null;
}

export interface FakeStreamRequest {
  method: string;
  url: URL;
  headers: Dictionary<string>;
}

// A Go duration as time.Duration.String writes one rounded to a second.
export function formatGoDuration(milliseconds: number): string {
  // Round(time.Second): halfway values away from zero.
  const sign: number = milliseconds < 0 ? -1 : 1;
  const seconds: number = Math.round(Math.abs(milliseconds) / 1000);

  if (seconds === 0) {
    return "0s";
  }

  const hours: number = Math.floor(seconds / 3600);
  const minutes: number = Math.floor((seconds % 3600) / 60);
  const rest: number = seconds % 60;

  let text: string = "";

  if (hours > 0) {
    text = `${hours}h${minutes}m${rest}s`;
  } else if (minutes > 0) {
    text = `${minutes}m${rest}s`;
  } else {
    text = `${rest}s`;
  }

  return sign < 0 ? `-${text}` : text;
}

export default class FakeCrowdSecDecisionStream {
  public now: number;
  public readonly requests: Array<FakeStreamRequest> = [];
  // An older LAPI's answers: null for an empty list.
  public writesNullForEmpty: boolean = false;
  // An older LAPI's filters: it knows neither dedup nor scenarios_not_containing.
  public ignoresDedupAndScenarioFilters: boolean = false;
  // The next answer fails the way an unreachable LAPI does.
  public unreachable: boolean = false;

  private readonly decisions: Array<FakeDecision> = [];
  private readonly bouncers: Map<string, FakeBouncer> = new Map();
  private nextId: number = 1;

  public constructor(data: { now: Date }) {
    this.now = data.now.getTime();
  }

  // `cscli bouncers add <name>`: the key it prints.
  public addBouncer(name: string, key: string): void {
    this.bouncers.set(key, { name, streamCursor: 0, lastPull: null });
  }

  public getBouncer(key: string): FakeBouncer | undefined {
    return this.bouncers.get(key);
  }

  // A decision made now, lasting `durationInMs`.
  public addDecision(data: {
    value: string;
    scope?: string | undefined;
    scenario?: string | undefined;
    type?: string | undefined;
    origin?: string | undefined;
    durationInMs: number;
    simulated?: boolean | undefined;
  }): FakeDecision {
    const id: number = this.nextId++;
    const decision: FakeDecision = {
      id,
      until: this.now + data.durationInMs,
      scenario: data.scenario ?? "crowdsecurity/ssh-bf",
      scope: data.scope ?? "Ip",
      value: data.value,
      type: data.type ?? "ban",
      origin: data.origin ?? "crowdsec",
      uuid: `00000000-0000-4000-8000-${String(id).padStart(12, "0")}`,
      simulated: data.simulated === true,
    };

    this.decisions.push(decision);

    return decision;
  }

  // `cscli decisions delete --id`: LAPI expires it now (ExpireDecisionByID), and keeps it.
  public deleteDecision(id: number): void {
    const decision: FakeDecision | undefined = this.decisions.find(
      (candidate: FakeDecision): boolean => {
        return candidate.id === id;
      },
    );

    if (decision) {
      decision.until = this.now;
    }
  }

  // An alert flushed with its decisions: gone from the database, never sent as deleted.
  public flushDecision(id: number): void {
    const index: number = this.decisions.findIndex(
      (candidate: FakeDecision): boolean => {
        return candidate.id === id;
      },
    );

    if (index !== -1) {
      this.decisions.splice(index, 1);
    }
  }

  public advance(milliseconds: number): void {
    this.now += milliseconds;
  }

  public readonly fetch: (
    request: DataSourceHttpRequest,
  ) => Promise<DataSourceHttpResponse> = async (
    request: DataSourceHttpRequest,
  ): Promise<DataSourceHttpResponse> => {
    const url: URL = new URL(request.url);
    const headers: Dictionary<string> = request.headers || {};

    this.requests.push({ method: request.method, url, headers });

    if (this.unreachable) {
      throw new Error(
        "Could not reach data source: connect ECONNREFUSED 127.0.0.1:8080",
      );
    }

    if (url.pathname !== "/v1/decisions/stream") {
      return this.answer(404, "404 page not found");
    }

    const bouncer: FakeBouncer | undefined = this.bouncers.get(
      headers["X-Api-Key"] || "",
    );

    if (!bouncer) {
      return this.answer(403, JSON.stringify({ message: "access forbidden" }));
    }

    const streamStartTime: number = this.now;
    const filters: URLSearchParams = url.searchParams;
    const startup: boolean = filters.get("startup") === "true";
    const latestId: number = this.decisions.reduce(
      (newest: number, decision: FakeDecision): number => {
        return Math.max(newest, decision.id);
      },
      0,
    );

    let cursor: number = bouncer.streamCursor;

    if (startup || cursor > latestId) {
      cursor = 0;
    }

    const added: Array<FakeDecision> = this.query(
      filters,
      (decision: FakeDecision): boolean => {
        return decision.until > this.now && decision.id > cursor;
      },
    );

    const since: number | null =
      !startup && bouncer.lastPull !== null ? bouncer.lastPull - 2000 : null;

    const deleted: Array<FakeDecision> = this.query(
      filters,
      (decision: FakeDecision): boolean => {
        return (
          decision.until < this.now &&
          (since === null || decision.until > since)
        );
      },
    );

    const body: string = JSON.stringify({
      new: this.formatList(added),
      deleted: this.formatList(deleted),
    });

    // The whole answer was written: the bouncer moves on.
    bouncer.streamCursor = latestId;
    bouncer.lastPull = streamStartTime;

    return this.answer(200, body);
  };

  private query(
    filters: URLSearchParams,
    timeCondition: (decision: FakeDecision) => boolean,
  ): Array<FakeDecision> {
    const scopes: Array<string> = (filters.get("scopes") || "ip,range")
      .split(",")
      .map((scope: string): string => {
        return scope.toLowerCase();
      });
    const dedup: boolean =
      this.ignoresDedupAndScenarioFilters || filters.get("dedup") !== "false";
    const notContaining: Array<string> = this.ignoresDedupAndScenarioFilters
      ? []
      : (filters.get("scenarios_not_containing") || "")
          .split(",")
          .filter(Boolean);
    const origins: Array<string> | null = filters.get("origins")
      ? filters.get("origins")!.split(",")
      : null;
    const includeSimulated: boolean =
      filters.has("simulated") && filters.get("simulated") !== "false";

    return this.decisions
      .filter((decision: FakeDecision): boolean => {
        if (!timeCondition(decision)) {
          return false;
        }

        if (decision.simulated && !includeSimulated) {
          return false;
        }

        if (!scopes.includes(decision.scope.toLowerCase())) {
          return false;
        }

        if (origins && !origins.includes(decision.origin)) {
          return false;
        }

        if (
          notContaining.some((word: string): boolean => {
            return decision.scenario.toLowerCase().includes(word.toLowerCase());
          })
        ) {
          return false;
        }

        // NOT EXISTS a longer one of the same value, type and scope, whatever its scenario.
        if (
          dedup &&
          this.decisions.some((other: FakeDecision): boolean => {
            return (
              other !== decision &&
              other.value === decision.value &&
              other.type === decision.type &&
              other.scope === decision.scope &&
              other.until > decision.until &&
              (includeSimulated || !other.simulated)
            );
          })
        ) {
          return false;
        }

        return true;
      })
      .sort((a: FakeDecision, b: FakeDecision): number => {
        return a.id - b.id;
      });
  }

  private formatList(decisions: Array<FakeDecision>): Array<JSONObject> | null {
    if (decisions.length === 0 && this.writesNullForEmpty) {
      return null;
    }

    return decisions.map((decision: FakeDecision): JSONObject => {
      return {
        duration: formatGoDuration(decision.until - this.now),
        id: decision.id,
        origin: decision.origin,
        scenario: decision.scenario,
        scope: decision.scope,
        type: decision.type,
        uuid: decision.uuid,
        value: decision.value,
      };
    });
  }

  private answer(statusCode: number, bodyText: string): DataSourceHttpResponse {
    let bodyJson: unknown = undefined;

    try {
      bodyJson = JSON.parse(bodyText);
    } catch {
      bodyJson = undefined;
    }

    return { statusCode, bodyText, bodyJson };
  }
}

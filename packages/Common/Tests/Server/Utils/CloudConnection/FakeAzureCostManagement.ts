import { DataSourceHttpRequest } from "../../../../Server/Utils/DataSource/HttpFetch";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import {
  FakeProviderApi,
  FakeResponse,
  createFakeProviderApi,
  json,
} from "../LlmObservability/FakeProviderApi";

/*
 * AZURE COST MANAGEMENT IN A TEST, LIMITED AS MICROSOFT DOCUMENTS IT.
 *
 * One tenant's Query API on a clock of the test's own: every query is
 * charged a QPU for each calendar month its timePeriod touches, and one
 * that would take any of the tenant's quotas - 12 QPU in 10 seconds, 60 in
 * a minute, 600 in an hour ("Manage Azure costs with automation", Query API
 * query processing units) - past its limit is refused as Azure refuses it:
 * HTTP 429 "Too many requests. Please retry.", with
 * x-ms-ratelimit-microsoft.costmanagement-qpu-retry-after saying in seconds
 * when it would fit. An answer carries qpu-consumed and qpu-remaining.
 *
 * It records what it was asked - each query's scope, days, QPU and time -
 * and the most QPU any window ever held, so a test can hold the read to the
 * documented limits. Other callers of the tenant (its people's cost analysis
 * in the portal) can be made to use some of the quota too.
 *
 * Beside the QPU quotas, Azure limits the requests of one scope (a
 * subscription: its "entity"), a limit Microsoft does not publish: real
 * answers turn a subscription away after four or five queries in quick
 * succession with "x-ms-ratelimit-microsoft.costmanagement-entity-retry-
 * after: 37" and "x-ms-ratelimit-remaining-microsoft.costmanagement-
 * entity-requests: DefaultQuota:0" (#12584). entityRequestsPerMinute holds
 * each subscription to that many queries a minute, every page counted, and
 * answerMs is how long each answer takes, on the test's clock: a large
 * subscription's pages are not answered at once.
 */

export const DOCUMENTED_QPU_QUOTAS: ReadonlyArray<{
  spanMs: number;
  limit: number;
}> = [
  { spanMs: 10 * 1000, limit: 12 },
  { spanMs: 60 * 1000, limit: 60 },
  { spanMs: 60 * 60 * 1000, limit: 600 },
];

export const FAKE_TENANT: string = "6f1d4a8b-2c3e-4d5f-8a9b-0c1d2e3f4a5b";

export const ENTITY_RETRY_AFTER_HEADER: string =
  "x-ms-ratelimit-microsoft.costmanagement-entity-retry-after";
export const ENTITY_REQUESTS_HEADER: string =
  "x-ms-ratelimit-remaining-microsoft.costmanagement-entity-requests";
export const QPU_RETRY_AFTER_HEADER: string =
  "x-ms-ratelimit-microsoft.costmanagement-qpu-retry-after";

const COLUMNS: Array<JSONObject> = [
  { name: "Cost", type: "Number" },
  { name: "UsageDate", type: "Number" },
  { name: "ResourceId", type: "String" },
  { name: "ServiceName", type: "String" },
  { name: "Currency", type: "String" },
];

// The test's clock: what time it is, and a wait that moves it on.
export class FakeClock {
  public nowMs: number;

  public constructor(start: Date) {
    this.nowMs = start.getTime();
  }

  public now(): Date {
    return new Date(this.nowMs);
  }

  public async sleep(milliseconds: number): Promise<void> {
    this.nowMs += Math.max(0, milliseconds);
  }

  public advance(milliseconds: number): void {
    this.nowMs += milliseconds;
  }
}

export interface FakeCostQuery {
  atMs: number;
  scope: string;
  subscriptionId: string;
  from: string;
  to: string;
  qpu: number;
  // What it was answered: 200, or 429 when a quota was spent.
  status: number;
  // What its headers said, as sent.
  headers: Dictionary<string>;
  clientType: string;
  // The cost asked for: AmortizedCost, or ActualCost.
  type: string;
  // Which page of the query it asked for: 0 for its first, else the row it starts at.
  offset: number;
  // The rows it was answered, when it was.
  rows: number;
}

// A QPU for each calendar month a period's days touch, as Azure deducts it.
export function qpuOfPeriod(from: string, to: string): number {
  const start: Date = new Date(from);
  const end: Date = new Date(to);

  return Math.max(
    1,
    (end.getUTCFullYear() - start.getUTCFullYear()) * 12 +
      (end.getUTCMonth() - start.getUTCMonth()) +
      1,
  );
}

export class FakeAzureCostManagement {
  public readonly clock: FakeClock;
  public readonly queries: Array<FakeCostQuery> = [];
  // The most QPU any window of each quota ever held, by its span.
  public readonly mostQpuInWindow: Map<number, number> = new Map();
  public readonly api: FakeProviderApi;
  // Charges against the tenant's quotas: OneUptime's and its other callers'.
  private charges: Array<{ atMs: number; qpu: number }> = [];
  // QPU the tenant's other callers use every 10 seconds, from when until when.
  private othersQpuPer10s: number = 0;
  private othersFromMs: number = 0;
  private othersUntilMs: number = 0;
  private othersChargedUntilMs: number = 0;
  // Each subscription's answered queries, by when: what its entity quota counts.
  private entityAnswers: Map<string, Array<number>> = new Map();
  private readonly entityRequestsPerMinute: number | undefined;
  private readonly answerMs: number;
  private readonly resourcesOf:
    | ((subscriptionId: string) => number)
    | undefined;

  public constructor(data: {
    clock: FakeClock;
    // Each subscription's rows for a day: a cost for each resource on each day.
    resourcesPerSubscription?: number | undefined;
    // Each subscription's own count of resources, when they differ.
    resourcesOf?: ((subscriptionId: string) => number) | undefined;
    // Rows a page holds, before nextLink.
    pageSize?: number | undefined;
    // Queries one subscription is answered in a minute, its pages counted: none when absent.
    entityRequestsPerMinute?: number | undefined;
    // How long each answer takes, on the test's clock.
    answerMs?: number | undefined;
  }) {
    this.clock = data.clock;
    this.entityRequestsPerMinute = data.entityRequestsPerMinute;
    this.answerMs = data.answerMs ?? 0;
    this.resourcesOf = data.resourcesOf;

    const resources: number = data.resourcesPerSubscription ?? 2;
    const pageSize: number = data.pageSize ?? 5000;

    this.api = createFakeProviderApi([
      {
        host: "login.microsoftonline.com",
        path: `/${FAKE_TENANT}/oauth2/v2.0/token`,
        method: "POST",
        respond: (): FakeResponse => {
          return json({ access_token: "azure-token", expires_in: 3599 });
        },
      },
      {
        host: "management.azure.com",
        path: /^\/subscriptions\/[^/]+\/providers\/Microsoft\.CostManagement\/query$/,
        method: "POST",
        respond: (request: DataSourceHttpRequest, url: URL): FakeResponse => {
          return this.answer({ request, url, resources, pageSize });
        },
      },
      {
        host: "management.azure.com",
        path: /^\/subscriptions\/[^/]+\/providers\/Microsoft\.Advisor\/recommendations$/,
        respond: (): FakeResponse => {
          return json({ value: [] });
        },
      },
    ]);
  }

  /*
   * The tenant's other callers - a person in the portal's cost analysis -
   * ask this many QPU every 10 seconds from now, for `forMs`: what fits the
   * quotas, as Azure holds them to the quotas too.
   */
  public othersUse(qpuPer10s: number, forMs: number): void {
    this.othersQpuPer10s = qpuPer10s;
    this.othersFromMs = this.clock.nowMs;
    this.othersUntilMs = this.clock.nowMs + forMs;
    this.othersChargedUntilMs = this.clock.nowMs;
  }

  // The QPU charged in the window of `spanMs` that ends at atMs.
  public usedQpu(atMs: number, spanMs: number): number {
    return this.charges
      .filter((charge: { atMs: number }): boolean => {
        return charge.atMs > atMs - spanMs && charge.atMs <= atMs;
      })
      .reduce((sum: number, charge: { qpu: number }): number => {
        return sum + charge.qpu;
      }, 0);
  }

  // The queries OneUptime sent that Azure turned away.
  public refused(): Array<FakeCostQuery> {
    return this.queries.filter((query: FakeCostQuery): boolean => {
      return query.status === 429;
    });
  }

  /*
   * The subscriptions answered in full, each with the days it was read
   * over and the cost it was asked for.
   */
  public answeredSubscriptions(): Map<
    string,
    Array<{ from: string; type: string }>
  > {
    const answered: Map<
      string,
      Array<{ from: string; type: string }>
    > = new Map();

    for (const query of this.queries) {
      if (query.status !== 200) {
        continue;
      }

      const list: Array<{ from: string; type: string }> =
        answered.get(query.subscriptionId) || [];
      list.push({ from: query.from, type: query.type });
      answered.set(query.subscriptionId, list);
    }

    return answered;
  }

  private chargeOthers(): void {
    if (this.othersQpuPer10s <= 0) {
      return;
    }

    // Their use, every 10 seconds, up to now: what the quotas let them have.
    while (
      this.othersChargedUntilMs + 10_000 <= this.clock.nowMs &&
      this.othersChargedUntilMs + 10_000 <= this.othersUntilMs
    ) {
      this.othersChargedUntilMs += 10_000;

      const atMs: number = this.othersChargedUntilMs;
      const fits: boolean = DOCUMENTED_QPU_QUOTAS.every(
        (quota: { spanMs: number; limit: number }): boolean => {
          return (
            this.usedQpu(atMs, quota.spanMs) + this.othersQpuPer10s <=
            quota.limit
          );
        },
      );

      if (atMs > this.othersFromMs && fits) {
        this.charges.push({ atMs, qpu: this.othersQpuPer10s });
      }
    }
  }

  // Seconds until a query of `qpu` fits every quota; 0 when it fits now.
  private waitSeconds(qpu: number): number {
    const nowMs: number = this.clock.nowMs;
    let waitMs: number = 0;

    for (const quota of DOCUMENTED_QPU_QUOTAS) {
      const inWindow: Array<{ atMs: number; qpu: number }> = this.charges
        .filter((charge: { atMs: number }): boolean => {
          return charge.atMs > nowMs - quota.spanMs;
        })
        .sort((a: { atMs: number }, b: { atMs: number }): number => {
          return a.atMs - b.atMs;
        });
      let used: number = inWindow.reduce(
        (sum: number, charge: { qpu: number }): number => {
          return sum + charge.qpu;
        },
        0,
      );

      for (const charge of inWindow) {
        if (used + qpu <= quota.limit) {
          break;
        }

        used -= charge.qpu;
        waitMs = Math.max(waitMs, charge.atMs + quota.spanMs - nowMs);
      }
    }

    return Math.ceil(waitMs / 1000);
  }

  private noteWindows(atMs: number): void {
    for (const quota of DOCUMENTED_QPU_QUOTAS) {
      this.mostQpuInWindow.set(
        quota.spanMs,
        Math.max(
          this.mostQpuInWindow.get(quota.spanMs) || 0,
          this.usedQpu(atMs, quota.spanMs),
        ),
      );
    }
  }

  // A subscription's queries answered in the minute up to atMs.
  private entityAnswersInMinute(
    subscriptionId: string,
    atMs: number,
  ): Array<number> {
    return (this.entityAnswers.get(subscriptionId) || []).filter(
      (answeredAtMs: number): boolean => {
        return answeredAtMs > atMs - 60_000 && answeredAtMs <= atMs;
      },
    );
  }

  private noteEntityAnswer(subscriptionId: string, atMs: number): void {
    const answers: Array<number> = this.entityAnswersInMinute(
      subscriptionId,
      atMs,
    );

    answers.push(atMs);
    this.entityAnswers.set(subscriptionId, answers);
  }

  // Seconds until the subscription may be answered again; 0 when it may now.
  private entityWaitSeconds(subscriptionId: string): number {
    if (this.entityRequestsPerMinute === undefined) {
      return 0;
    }

    const answers: Array<number> = this.entityAnswersInMinute(
      subscriptionId,
      this.clock.nowMs,
    ).sort((a: number, b: number): number => {
      return a - b;
    });

    if (answers.length < this.entityRequestsPerMinute) {
      return 0;
    }

    // Until enough of the oldest leave the minute.
    const freeingAtMs: number =
      answers[answers.length - this.entityRequestsPerMinute]! + 60_000;

    return Math.max(1, Math.ceil((freeingAtMs - this.clock.nowMs) / 1000));
  }

  private answer(data: {
    request: DataSourceHttpRequest;
    url: URL;
    resources: number;
    pageSize: number;
  }): FakeResponse {
    this.chargeOthers();

    const body: JSONObject = JSON.parse(
      String(data.request.body),
    ) as JSONObject;
    const period: JSONObject = (body["timePeriod"] || {}) as JSONObject;
    const from: string = String(period["from"] || "");
    const to: string = String(period["to"] || "");
    const qpu: number = qpuOfPeriod(from, to);
    const subscriptionId: string = data.url.pathname.split("/")[2]!;
    const resources: number = this.resourcesOf
      ? this.resourcesOf(subscriptionId)
      : data.resources;
    const offset: number = Number(data.url.searchParams.get("$skiptoken") || 0);
    const wait: number = this.waitSeconds(qpu);
    const entityWait: number = this.entityWaitSeconds(subscriptionId);
    const record: FakeCostQuery = {
      atMs: this.clock.nowMs,
      scope: `/subscriptions/${subscriptionId}`,
      subscriptionId,
      from,
      to,
      qpu,
      status: 200,
      headers: {},
      clientType: String((data.request.headers || {})["ClientType"] || ""),
      type: String(body["type"] || ""),
      offset,
      rows: 0,
    };

    this.queries.push(record);
    // The answer takes its time: the clock is past it once it comes.
    this.clock.advance(this.answerMs);

    // The scope's own limit, said as real answers say it.
    if (entityWait > 0) {
      record.status = 429;
      record.headers = {
        [ENTITY_RETRY_AFTER_HEADER]: String(entityWait),
        [ENTITY_REQUESTS_HEADER]: "DefaultQuota:0",
        "x-ms-ratelimit-remaining-microsoft.costmanagement-tenant-requests":
          "DefaultQuota:15",
        "x-ms-ratelimit-microsoft.costmanagement-clienttype-retry-after": "0",
      };

      return {
        status: 429,
        body: {
          error: { code: "429", message: "Too many requests. Please retry." },
        },
        headers: record.headers,
      };
    }

    if (wait > 0) {
      record.status = 429;
      record.headers = {
        "x-ms-ratelimit-microsoft.costmanagement-qpu-retry-after": String(wait),
        "x-ms-ratelimit-microsoft.costmanagement-qpu-consumed": "0",
      };

      return {
        status: 429,
        body: {
          error: { code: "429", message: "Too many requests. Please retry." },
        },
        headers: record.headers,
      };
    }

    this.charges.push({ atMs: record.atMs, qpu });
    this.noteWindows(record.atMs);
    this.noteEntityAnswer(subscriptionId, record.atMs);

    /*
     * A cost for each resource on each day of the period, day by day: the
     * rows of this page alone are made, so a subscription of thousands of
     * resources is answered as fast as one of two.
     */
    const firstDay: number = Date.UTC(
      new Date(from).getUTCFullYear(),
      new Date(from).getUTCMonth(),
      new Date(from).getUTCDate(),
    );
    const days: number =
      Math.floor((new Date(to).getTime() - firstDay) / (24 * 60 * 60 * 1000)) +
      1;
    const totalRows: number = Math.max(0, days) * resources;
    const page: Array<Array<unknown>> = [];

    for (
      let index: number = offset;
      index < Math.min(totalRows, offset + data.pageSize);
      index++
    ) {
      const day: Date = new Date(
        firstDay + Math.floor(index / resources) * 24 * 60 * 60 * 1000,
      );

      page.push([
        1.25,
        Number(day.toISOString().slice(0, 10).replace(/-/g, "")),
        `/subscriptions/${subscriptionId}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm-${index % resources}`,
        "Virtual Machines",
        "USD",
      ]);
    }

    const next: number = offset + data.pageSize;
    record.rows = page.length;
    record.headers = {
      "x-ms-ratelimit-microsoft.costmanagement-qpu-consumed": String(qpu),
      "x-ms-ratelimit-microsoft.costmanagement-qpu-remaining":
        DOCUMENTED_QPU_QUOTAS.map(
          (quota: { spanMs: number; limit: number }): string => {
            return `QueryQuota${quota.spanMs / 1000}s:${
              quota.limit - this.usedQpu(record.atMs, quota.spanMs)
            }`;
          },
        ).join(","),
      ...(this.entityRequestsPerMinute !== undefined
        ? {
            [ENTITY_REQUESTS_HEADER]: `DefaultQuota:${Math.max(
              0,
              this.entityRequestsPerMinute -
                this.entityAnswersInMinute(subscriptionId, record.atMs).length,
            )}`,
          }
        : {}),
    };

    // Its rows as Cost Management answers them: each a list of numbers and text.
    const answer: JSONObject = {
      properties: {
        columns: COLUMNS,
        rows: page as unknown as JSONObject,
        ...(next < totalRows
          ? {
              nextLink: `https://management.azure.com/subscriptions/${subscriptionId}/providers/Microsoft.CostManagement/query?api-version=2023-11-01&$skiptoken=${next}`,
            }
          : {}),
      },
    };

    return { status: 200, body: answer, headers: record.headers };
  }
}

// Fifty subscription ids, as a tenant of fifty would have them.
export function makeSubscriptionIds(count: number): Array<string> {
  return Array.from({ length: count }, (_value: unknown, index: number) => {
    const hex: string = index.toString(16).padStart(12, "0");
    return `aaaaaaaa-bbbb-4ccc-8ddd-${hex}`;
  });
}

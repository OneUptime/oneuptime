import {
  KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS,
  KEPT_PAYMENT_METHOD_MAX_AGE_IN_MS,
  SHARED_APPROVAL_TTL_IN_SECONDS,
  SHARED_DENIAL_TTL_IN_SECONDS,
  Service,
} from "../../../Server/Services/PayAsYouGoBillingService";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import BillingService from "../../../Server/Services/BillingService";
import ProjectService from "../../../Server/Services/ProjectService";
import PromoCodeService from "../../../Server/Services/PromoCodeService";
import logger from "../../../Server/Utils/Logger";
import Project from "../../../Models/DatabaseModels/Project";
import SubscriptionPlan, {
  PlanType,
} from "../../../Types/Billing/SubscriptionPlan";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * TELEMETRY ADMISSION ACROSS SERVERS (#12353).
 *
 * Every ingested batch asks whether its project may incur usage charges
 * (PayAsYouGoBillingService.canUsePayAsYouGo with allowStaleDenial). Each
 * server kept its own answer - a minute for an approval, ten seconds for a
 * refusal - and worked it out again on its own: a Postgres read per project
 * per server per minute, and for a Free project a Stripe read on top (four
 * for one with no card, every ten seconds). Twenty servers and a thousand
 * Free projects with a card were over three hundred Stripe reads a second.
 *
 * Here several Service instances - one per server - share one fake Valkey,
 * one fake Project table and one fake Stripe account, on a fake clock, and
 * the issue's acceptance criteria are pinned:
 *
 *   - servers admitting projects for ten minutes ask Stripe nothing;
 *   - Postgres is read once per project per shared answer, however many
 *     servers there are;
 *   - a card added on the billing page admits the project on every server
 *     within seconds - including when a server's check read Stripe just
 *     before the card was added.
 */

jest.mock("../../../Server/Services/BillingService", () => {
  return {
    __esModule: true,
    default: {
      isBillingEnabled: jest.fn(),
      hasPaymentMethods: jest.fn(),
      getSubscription: jest.fn(),
      getMeteredBillingStartDate: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      findOneBy: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
      updateColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Services/PromoCodeService", () => {
  return {
    __esModule: true,
    default: { findOneBy: jest.fn() },
  };
});

jest.mock("../../../Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      getStrings: jest.fn(),
      setString: jest.fn(),
      incrementWithExpiry: jest.fn(),
      deleteKey: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const START: number = Date.UTC(2026, 11, 3, 9, 0, 0);
const ADMISSION: { allowStaleDenial: boolean } = { allowStaleDenial: true };

class FakeClock {
  public at: number = START;

  public advance(ms: number): void {
    this.at += ms;
  }
}

// Valkey, as GlobalCache's calls use it: keys expire on the fake clock.
class FakeValkey {
  public isDown: boolean = false;
  public reads: number = 0;
  private entries: Map<string, { value: string; expiresAt: number }> =
    new Map();

  public constructor(private clock: FakeClock) {}

  private live(key: string): string | null {
    const entry: { value: string; expiresAt: number } | undefined =
      this.entries.get(key);

    if (!entry || entry.expiresAt <= this.clock.at) {
      this.entries.delete(key);
      return null;
    }

    return entry.value;
  }

  private reachable(): void {
    if (this.isDown) {
      throw new Error("Cache is not connected");
    }
  }

  public async getStrings(
    namespace: string,
    keys: Array<string>,
  ): Promise<Array<string | null>> {
    this.reachable();
    this.reads++;

    return keys.map((key: string) => {
      return this.live(`${namespace}-${key}`);
    });
  }

  public async setString(
    namespace: string,
    key: string,
    value: string,
    options: { expiresInSeconds: number },
  ): Promise<void> {
    this.reachable();
    this.entries.set(`${namespace}-${key}`, {
      value: value,
      expiresAt: this.clock.at + options.expiresInSeconds * 1000,
    });
  }

  public async incrementWithExpiry(
    namespace: string,
    key: string,
    options: { expiresInSeconds: number },
  ): Promise<number> {
    this.reachable();

    const fullKey: string = `${namespace}-${key}`;
    const current: string | null = this.live(fullKey);

    if (current === null) {
      this.entries.set(fullKey, {
        value: "1",
        expiresAt: this.clock.at + options.expiresInSeconds * 1000,
      });
      return 1;
    }

    const next: number = Number(current) + 1;
    this.entries.get(fullKey)!.value = String(next);
    return next;
  }

  public async deleteKey(namespace: string, key: string): Promise<void> {
    this.reachable();
    this.entries.delete(`${namespace}-${key}`);
  }

  public get(namespace: string, key: string): string | null {
    return this.live(`${namespace}-${key}`);
  }

  public put(namespace: string, key: string, value: string): void {
    this.entries.set(`${namespace}-${key}`, {
      value: value,
      expiresAt: this.clock.at + 60_000,
    });
  }
}

interface ProjectRow {
  id: ObjectID;
  paymentProviderPlanId: string;
  paymentProviderCustomerId: string;
  paymentProviderHasPaymentMethod: boolean | null;
  paymentProviderPaymentMethodReadAt: Date | null;
}

// The Project table, written by compare-and-set as the real statement does.
class FakeProjects {
  public rows: Map<string, ProjectRow> = new Map();
  public reads: number = 0;
  public writes: number = 0;

  public row(projectId: ObjectID): ProjectRow {
    return this.rows.get(projectId.toString())!;
  }

  private toProject(row: ProjectRow): Project {
    const project: Project = new Project();
    project.id = row.id;
    project.paymentProviderPlanId = row.paymentProviderPlanId;
    project.paymentProviderCustomerId = row.paymentProviderCustomerId;
    // A null column is read as no value at all, as TypeORM reads it.
    if (row.paymentProviderHasPaymentMethod !== null) {
      project.paymentProviderHasPaymentMethod =
        row.paymentProviderHasPaymentMethod;
    }
    if (row.paymentProviderPaymentMethodReadAt) {
      project.paymentProviderPaymentMethodReadAt = new Date(
        row.paymentProviderPaymentMethodReadAt.getTime(),
      );
    }
    return project;
  }

  public async findOneById(input: { id: ObjectID }): Promise<Project | null> {
    this.reads++;
    const row: ProjectRow | undefined = this.rows.get(input.id.toString());
    return row ? this.toProject(row) : null;
  }

  public async findOneBy(input: {
    query: { paymentProviderCustomerId: string };
  }): Promise<Project | null> {
    this.reads++;

    for (const row of this.rows.values()) {
      if (
        row.paymentProviderCustomerId === input.query.paymentProviderCustomerId
      ) {
        return this.toProject(row);
      }
    }

    return null;
  }

  public async compareAndSet(input: {
    id: ObjectID;
    data: {
      paymentProviderHasPaymentMethod: boolean;
      paymentProviderPaymentMethodReadAt: Date;
    };
    expectedData: { paymentProviderPaymentMethodReadAt: Date | null };
  }): Promise<boolean> {
    const row: ProjectRow | undefined = this.rows.get(input.id.toString());

    if (!row) {
      return false;
    }

    const expected: number | null = input.expectedData
      .paymentProviderPaymentMethodReadAt
      ? input.expectedData.paymentProviderPaymentMethodReadAt.getTime()
      : null;
    const held: number | null = row.paymentProviderPaymentMethodReadAt
      ? row.paymentProviderPaymentMethodReadAt.getTime()
      : null;

    // Only what is expected is compared, as the real statement's WHERE.
    if (
      "paymentProviderPaymentMethodReadAt" in input.expectedData &&
      expected !== held
    ) {
      return false;
    }

    row.paymentProviderHasPaymentMethod =
      input.data.paymentProviderHasPaymentMethod;
    row.paymentProviderPaymentMethodReadAt = new Date(
      input.data.paymentProviderPaymentMethodReadAt.getTime(),
    );
    this.writes++;
    return true;
  }
}

// Stripe's answer per customer; a read can be held to land later.
class FakeStripe {
  public cards: Map<string, boolean> = new Map();
  public reads: number = 0;
  public holdNextRead: Promise<void> | null = null;

  public async hasPaymentMethods(customerId: string): Promise<boolean> {
    this.reads++;
    // Answered as Stripe has it now, landing when let go.
    const answer: boolean = this.cards.get(customerId) || false;
    const hold: Promise<void> | null = this.holdNextRead;
    this.holdNextRead = null;

    if (hold) {
      await hold;
    }

    return answer;
  }
}

type ProjectKind = "card" | "no-card" | "paid" | "not-read-yet";

describe("telemetry admission across servers", () => {
  let clock: FakeClock;
  let valkey: FakeValkey;
  let projects: FakeProjects;
  let stripe: FakeStripe;

  const addProject: (kind: ProjectKind, index: number) => ObjectID = (
    kind: ProjectKind,
    index: number,
  ): ObjectID => {
    const id: ObjectID = new ObjectID(
      `12353000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
    );
    const customerId: string = `cus_${kind}_${index}`;

    stripe.cards.set(customerId, kind === "card");

    projects.rows.set(id.toString(), {
      id: id,
      paymentProviderPlanId: kind === "paid" ? "growth" : "free",
      paymentProviderCustomerId: customerId,
      // Read from Stripe a while ago: within the ages a kept answer is used.
      paymentProviderHasPaymentMethod:
        kind === "card" ? true : kind === "no-card" ? false : null,
      paymentProviderPaymentMethodReadAt:
        kind === "card" || kind === "no-card"
          ? new Date(START - 10 * 60 * 1000)
          : null,
    });

    return id;
  };

  beforeEach(() => {
    jest.clearAllMocks();

    clock = new FakeClock();
    valkey = new FakeValkey(clock);
    projects = new FakeProjects();
    stripe = new FakeStripe();

    getJestSpyOn(Date, "now").mockImplementation(() => {
      return clock.at;
    });

    getJestSpyOn(BillingService, "isBillingEnabled").mockReturnValue(true);
    getJestSpyOn(BillingService, "hasPaymentMethods").mockImplementation(((
      customerId: string,
    ) => {
      return stripe.hasPaymentMethods(customerId);
    }) as never);
    getJestSpyOn(ProjectService, "findOneById").mockImplementation(((input: {
      id: ObjectID;
    }) => {
      return projects.findOneById(input);
    }) as never);
    getJestSpyOn(ProjectService, "findOneBy").mockImplementation(((input: {
      query: { paymentProviderCustomerId: string };
    }) => {
      return projects.findOneBy(input);
    }) as never);
    getJestSpyOn(
      ProjectService,
      "compareAndSetColumnsByIdWithoutHooks",
    ).mockImplementation(((input: never) => {
      return projects.compareAndSet(input);
    }) as never);
    getJestSpyOn(PromoCodeService, "findOneBy").mockResolvedValue(null);

    getJestSpyOn(GlobalCache, "getStrings").mockImplementation(((
      namespace: string,
      keys: Array<string>,
    ) => {
      return valkey.getStrings(namespace, keys);
    }) as never);
    getJestSpyOn(GlobalCache, "setString").mockImplementation(((
      namespace: string,
      key: string,
      value: string,
      options: { expiresInSeconds: number },
    ) => {
      return valkey.setString(namespace, key, value, options);
    }) as never);
    getJestSpyOn(GlobalCache, "incrementWithExpiry").mockImplementation(((
      namespace: string,
      key: string,
      options: { expiresInSeconds: number },
    ) => {
      return valkey.incrementWithExpiry(namespace, key, options);
    }) as never);
    getJestSpyOn(GlobalCache, "deleteKey").mockImplementation(((
      namespace: string,
      key: string,
    ) => {
      return valkey.deleteKey(namespace, key);
    }) as never);

    getJestSpyOn(
      SubscriptionPlan,
      "getSubscriptionPlanById",
    ).mockImplementation(((planId: string) => {
      return planId === "growth"
        ? new SubscriptionPlan(
            "growth",
            "growth_yearly",
            PlanType.Growth,
            20,
            200,
            1,
            14,
          )
        : new SubscriptionPlan(
            "free",
            "free_yearly",
            PlanType.Free,
            0,
            0,
            0,
            0,
          );
    }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("servers admitting telemetry for ten minutes", () => {
    /*
     * Every server asks for every project every ten seconds, as a project's
     * collectors reaching every server would make it.
     */
    const ingestForTenMinutes: (data: {
      servers: Array<Service>;
      projectIds: Array<ObjectID>;
    }) => Promise<Map<string, Set<boolean>>> = async (data: {
      servers: Array<Service>;
      projectIds: Array<ObjectID>;
    }): Promise<Map<string, Set<boolean>>> => {
      const answers: Map<string, Set<boolean>> = new Map();

      for (let second: number = 0; second < 600; second += 10) {
        for (const server of data.servers) {
          for (const projectId of data.projectIds) {
            const answer: boolean = await server.canUsePayAsYouGo(
              projectId,
              ADMISSION,
            );
            const seen: Set<boolean> =
              answers.get(projectId.toString()) || new Set();
            seen.add(answer);
            answers.set(projectId.toString(), seen);
          }
        }

        clock.advance(10_000);
      }

      return answers;
    };

    const addProjects: () => {
      card: Array<ObjectID>;
      noCard: Array<ObjectID>;
      paid: Array<ObjectID>;
    } = (): {
      card: Array<ObjectID>;
      noCard: Array<ObjectID>;
      paid: Array<ObjectID>;
    } => {
      const ids: {
        card: Array<ObjectID>;
        noCard: Array<ObjectID>;
        paid: Array<ObjectID>;
      } = { card: [], noCard: [], paid: [] };

      for (let index: number = 0; index < 50; index++) {
        ids.card.push(addProject("card", index));
        ids.noCard.push(addProject("no-card", 100 + index));
        ids.paid.push(addProject("paid", 200 + index));
      }

      return ids;
    };

    it("ask Stripe nothing, and Postgres once a project per shared answer, however many servers there are", async () => {
      const ids: {
        card: Array<ObjectID>;
        noCard: Array<ObjectID>;
        paid: Array<ObjectID>;
      } = addProjects();
      const all: Array<ObjectID> = [...ids.card, ...ids.noCard, ...ids.paid];

      const servers: Array<Service> = Array.from(
        { length: 20 },
        (): Service => {
          return new Service();
        },
      );

      const answers: Map<string, Set<boolean>> = await ingestForTenMinutes({
        servers: servers,
        projectIds: all,
      });

      // Each project answered the same throughout, and rightly.
      for (const projectId of [...ids.card, ...ids.paid]) {
        expect(answers.get(projectId.toString())).toEqual(new Set([true]));
      }
      for (const projectId of ids.noCard) {
        expect(answers.get(projectId.toString())).toEqual(new Set([false]));
      }

      // 180,000 admission checks: no Stripe read at all.
      expect(stripe.reads).toBe(0);

      /*
       * Postgres: an approval is shared ten minutes, so once for each of
       * the hundred approved projects; a refusal a minute, so ten times for
       * each of the fifty refused. Not once per server.
       */
      const approvalWindows: number = Math.ceil(
        600 / SHARED_APPROVAL_TTL_IN_SECONDS,
      );
      const denialWindows: number = Math.ceil(
        600 / SHARED_DENIAL_TTL_IN_SECONDS,
      );
      expect(projects.reads).toBe(100 * approvalWindows + 50 * denialWindows);
      expect(projects.reads).toBe(600);
    });

    it("read Postgres exactly as often with one server as with twenty", async () => {
      const ids: {
        card: Array<ObjectID>;
        noCard: Array<ObjectID>;
        paid: Array<ObjectID>;
      } = addProjects();

      await ingestForTenMinutes({
        servers: [new Service()],
        projectIds: [...ids.card, ...ids.noCard, ...ids.paid],
      });

      expect(projects.reads).toBe(600);
      expect(stripe.reads).toBe(0);
    });

    it("read Stripe once per project not read yet, and never again while its answer is kept", async () => {
      const notReadYet: Array<ObjectID> = [];

      for (let index: number = 0; index < 30; index++) {
        notReadYet.push(addProject("not-read-yet", 300 + index));
      }

      // Half of them have a card at Stripe.
      notReadYet.forEach((projectId: ObjectID, index: number) => {
        stripe.cards.set(
          projects.row(projectId).paymentProviderCustomerId,
          index % 2 === 0,
        );
      });

      const answers: Map<string, Set<boolean>> = await ingestForTenMinutes({
        servers: Array.from({ length: 5 }, (): Service => {
          return new Service();
        }),
        projectIds: notReadYet,
      });

      expect(stripe.reads).toBe(30);
      notReadYet.forEach((projectId: ObjectID, index: number) => {
        expect(answers.get(projectId.toString())).toEqual(
          new Set([index % 2 === 0]),
        );
        expect(projects.row(projectId).paymentProviderHasPaymentMethod).toBe(
          index % 2 === 0,
        );
      });
    });
  });

  describe("a card added on the billing page", () => {
    /*
     * What BillingPaymentMethodService does once the page reads the
     * payment methods, which it does right after a card is added: keep the
     * answer, then tell every server.
     */
    const billingPageReadsTheCard: (
      server: Service,
      projectId: ObjectID,
    ) => Promise<void> = async (
      server: Service,
      projectId: ObjectID,
    ): Promise<void> => {
      const readStartedAt: Date = new Date(Date.now());
      const hasPaymentMethod: boolean = await stripe.hasPaymentMethods(
        projects.row(projectId).paymentProviderCustomerId,
      );

      await server.keepPaymentMethod({
        projectId: projectId,
        hasPaymentMethod: hasPaymentMethod,
        readStartedAt: readStartedAt,
      });
      await server.invalidate(projectId);
    };

    it("admits the project on the server that read it at once, and on every other within ten seconds", async () => {
      const projectId: ObjectID = addProject("no-card", 1);
      const servers: Array<Service> = [new Service(), new Service()];

      for (const server of servers) {
        await expect(
          server.canUsePayAsYouGo(projectId, ADMISSION),
        ).resolves.toBe(false);
      }

      clock.advance(3_000);
      stripe.cards.set(projects.row(projectId).paymentProviderCustomerId, true);
      await billingPageReadsTheCard(servers[0]!, projectId);

      expect(projects.row(projectId).paymentProviderHasPaymentMethod).toBe(
        true,
      );
      await expect(
        servers[0]!.canUsePayAsYouGo(projectId, ADMISSION),
      ).resolves.toBe(true);

      // The other server's own copy of the refusal lasts its ten seconds.
      await expect(
        servers[1]!.canUsePayAsYouGo(projectId, ADMISSION),
      ).resolves.toBe(false);
      clock.advance(7_001);
      await expect(
        servers[1]!.canUsePayAsYouGo(projectId, ADMISSION),
      ).resolves.toBe(true);

      // The page's own read only.
      expect(stripe.reads).toBe(1);
    });

    it("admits it everywhere even when a server's check read Stripe just before the card was added", async () => {
      const projectId: ObjectID = addProject("not-read-yet", 2);
      const servers: Array<Service> = [
        new Service(),
        new Service(),
        new Service(),
      ];

      // Server 1 asks Stripe, which answers "no card"; the answer lands late.
      let land: () => void = (): void => {};
      stripe.holdNextRead = new Promise<void>((resolve: () => void) => {
        land = resolve;
      });
      const lateCheck: Promise<boolean> = servers[1]!.canUsePayAsYouGo(
        projectId,
        ADMISSION,
      );
      // Until its read is under way.
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
      expect(stripe.reads).toBe(1);

      // Meanwhile the card is added, and the billing page on server 0 reads it.
      clock.advance(1_000);
      stripe.cards.set(projects.row(projectId).paymentProviderCustomerId, true);
      await billingPageReadsTheCard(servers[0]!, projectId);

      // The late answer lands: server 1's own check answers what it read...
      land();
      await expect(lateCheck).resolves.toBe(false);

      // ...but neither the project's kept answer nor the shared one is it.
      expect(projects.row(projectId).paymentProviderHasPaymentMethod).toBe(
        true,
      );
      await expect(
        servers[2]!.canUsePayAsYouGo(projectId, ADMISSION),
      ).resolves.toBe(true);
      clock.advance(10_001);
      await expect(
        servers[1]!.canUsePayAsYouGo(projectId, ADMISSION),
      ).resolves.toBe(true);
      await expect(
        servers[0]!.canUsePayAsYouGo(projectId, ADMISSION),
      ).resolves.toBe(true);
      expect(stripe.reads).toBe(2);
    });
  });

  describe("the answer kept on the project", () => {
    it("answers admission while it is younger than a day for a card, and an hour for none", async () => {
      const card: ObjectID = addProject("card", 1);
      const noCard: ObjectID = addProject("no-card", 2);
      const server: Service = new Service();

      projects.row(card).paymentProviderPaymentMethodReadAt = new Date(
        START - KEPT_PAYMENT_METHOD_MAX_AGE_IN_MS + 60_000,
      );
      projects.row(noCard).paymentProviderPaymentMethodReadAt = new Date(
        START - KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS + 60_000,
      );

      await expect(server.canUsePayAsYouGo(card, ADMISSION)).resolves.toBe(
        true,
      );
      await expect(server.canUsePayAsYouGo(noCard, ADMISSION)).resolves.toBe(
        false,
      );
      expect(stripe.reads).toBe(0);

      // Two minutes on, both are past their age, and Stripe is asked again.
      clock.advance(2 * 60_000);
      await server.invalidate(card);
      await server.invalidate(noCard);
      stripe.cards.set(projects.row(noCard).paymentProviderCustomerId, true);

      await expect(server.canUsePayAsYouGo(card, ADMISSION)).resolves.toBe(
        true,
      );
      await expect(server.canUsePayAsYouGo(noCard, ADMISSION)).resolves.toBe(
        true,
      );
      expect(stripe.reads).toBe(2);

      // Kept again, as of when the reads started.
      expect(projects.row(card).paymentProviderPaymentMethodReadAt).toEqual(
        new Date(clock.at),
      );
      expect(projects.row(noCard).paymentProviderHasPaymentMethod).toBe(true);
    });

    it("answers any other cached check only for a card on file: a refusal is read through, as it always was", async () => {
      const card: ObjectID = addProject("card", 1);
      const noCard: ObjectID = addProject("no-card", 2);
      const server: Service = new Service();

      // A card added in Stripe's own dashboard, which nothing told OneUptime of.
      stripe.cards.set(projects.row(noCard).paymentProviderCustomerId, true);

      await expect(server.canUsePayAsYouGo(card)).resolves.toBe(true);
      expect(stripe.reads).toBe(0);

      await expect(server.canUsePayAsYouGo(noCard)).resolves.toBe(true);
      expect(stripe.reads).toBe(1);
      expect(projects.row(noCard).paymentProviderHasPaymentMethod).toBe(true);
    });

    it("never answers a live check, which reads Stripe and keeps what it read", async () => {
      const card: ObjectID = addProject("card", 1);
      const servers: Array<Service> = [new Service(), new Service()];

      await expect(servers[1]!.canUsePayAsYouGo(card, ADMISSION)).resolves.toBe(
        true,
      );

      // The card was removed in Stripe's own dashboard.
      stripe.cards.set(projects.row(card).paymentProviderCustomerId, false);
      clock.advance(1_000);

      await expect(
        servers[0]!.canUsePayAsYouGo(card, { useCache: false }),
      ).resolves.toBe(false);
      expect(stripe.reads).toBe(1);
      expect(projects.row(card).paymentProviderHasPaymentMethod).toBe(false);

      // The change was told to every server: the other works it out again.
      clock.advance(60_001);
      await expect(servers[1]!.canUsePayAsYouGo(card, ADMISSION)).resolves.toBe(
        false,
      );
      expect(stripe.reads).toBe(1);
    });

    it("tells no server anything when a read finds what was kept already", async () => {
      const card: ObjectID = addProject("card", 1);
      const server: Service = new Service();

      await server.canUsePayAsYouGo(card, { useCache: false });

      expect(projects.row(card).paymentProviderPaymentMethodReadAt).toEqual(
        new Date(START),
      );
      expect(GlobalCache.incrementWithExpiry).not.toHaveBeenCalled();
    });

    it("is never overwritten by a read that started before the one kept", async () => {
      const card: ObjectID = addProject("card", 1);
      const server: Service = new Service();
      const keptAt: Date =
        projects.row(card).paymentProviderPaymentMethodReadAt!;

      await server.keepPaymentMethod({
        projectId: card,
        hasPaymentMethod: false,
        readStartedAt: new Date(keptAt.getTime() - 1),
      });
      await server.keepPaymentMethod({
        projectId: card,
        hasPaymentMethod: false,
        readStartedAt: keptAt,
      });

      expect(projects.row(card).paymentProviderHasPaymentMethod).toBe(true);
      expect(projects.writes).toBe(0);
    });

    it("is kept when another writer moved it on since, if this read started later still", async () => {
      const card: ObjectID = addProject("card", 1);
      const server: Service = new Service();
      const stale: { hasPaymentMethod: boolean; readAt: Date } = {
        hasPaymentMethod: true,
        readAt: new Date(START - 60 * 60 * 1000),
      };

      await server.keepPaymentMethod({
        projectId: card,
        hasPaymentMethod: false,
        readStartedAt: new Date(START),
        kept: stale,
      });

      expect(projects.row(card)).toEqual(
        expect.objectContaining({
          paymentProviderHasPaymentMethod: false,
          paymentProviderPaymentMethodReadAt: new Date(START),
        }),
      );
      expect(GlobalCache.incrementWithExpiry).toHaveBeenCalledTimes(1);
    });

    it("never throws: what could not be kept is read again next time", async () => {
      const card: ObjectID = addProject("card", 1);
      getJestSpyOn(
        ProjectService,
        "compareAndSetColumnsByIdWithoutHooks",
      ).mockRejectedValue(new Error("Database not connected"));

      await expect(
        new Service().keepPaymentMethod({
          projectId: card,
          hasPaymentMethod: false,
          readStartedAt: new Date(START),
        }),
      ).resolves.toBeUndefined();
      expect(logger.warn).toHaveBeenCalledWith(
        expect.stringContaining("read from the payment provider again"),
      );
    });
  });

  describe("Stripe's payment method webhooks", () => {
    it("read the customer's payment methods again, keep the answer and tell every server", async () => {
      const noCard: ObjectID = addProject("no-card", 1);
      const servers: Array<Service> = [new Service(), new Service()];

      await expect(
        servers[1]!.canUsePayAsYouGo(noCard, ADMISSION),
      ).resolves.toBe(false);

      stripe.cards.set(projects.row(noCard).paymentProviderCustomerId, true);
      clock.advance(1_000);

      await expect(
        servers[0]!.refreshKeptPaymentMethod(
          projects.row(noCard).paymentProviderCustomerId,
        ),
      ).resolves.toBe(true);

      expect(projects.row(noCard).paymentProviderHasPaymentMethod).toBe(true);
      clock.advance(10_001);
      await expect(
        servers[1]!.canUsePayAsYouGo(noCard, ADMISSION),
      ).resolves.toBe(true);
    });

    it("read nothing for a customer no project has", async () => {
      await expect(
        new Service().refreshKeptPaymentMethod("cus_of_no_project"),
      ).resolves.toBe(false);
      expect(stripe.reads).toBe(0);
    });
  });

  describe("the shared answer", () => {
    it("is believed only under the project's generation, and only as an answer", async () => {
      const card: ObjectID = addProject("card", 1);
      const server: Service = new Service();

      // A refusal from another generation, and something that is no answer.
      valkey.put("billing-admission", `${card.toString()}-generation`, "4");
      valkey.put("billing-admission", card.toString(), "none|3");

      await expect(server.canUsePayAsYouGo(card, ADMISSION)).resolves.toBe(
        true,
      );
      expect(valkey.get("billing-admission", card.toString())).toBe(
        "payment-method|4",
      );

      const other: Service = new Service();
      valkey.put("billing-admission", card.toString(), "maybe|4");
      await expect(other.canUsePayAsYouGo(card, ADMISSION)).resolves.toBe(true);
      expect(projects.reads).toBe(2);
    });

    it("answers a check that reads refusals through only when it is an approval", async () => {
      const noCard: ObjectID = addProject("no-card", 1);
      const servers: Array<Service> = [new Service(), new Service()];

      await servers[0]!.canUsePayAsYouGo(noCard, ADMISSION);
      expect(valkey.get("billing-admission", noCard.toString())).toBe("none|0");

      stripe.cards.set(projects.row(noCard).paymentProviderCustomerId, true);
      await expect(servers[1]!.canUsePayAsYouGo(noCard)).resolves.toBe(true);
      expect(stripe.reads).toBe(1);
    });

    it("costs a check its shortcut when Valkey is out of reach, never its answer", async () => {
      const card: ObjectID = addProject("card", 1);
      const noCard: ObjectID = addProject("no-card", 2);
      valkey.isDown = true;

      const server: Service = new Service();

      await expect(server.canUsePayAsYouGo(card, ADMISSION)).resolves.toBe(
        true,
      );
      await expect(server.canUsePayAsYouGo(noCard, ADMISSION)).resolves.toBe(
        false,
      );
      await expect(server.invalidate(card)).resolves.toBeUndefined();
      expect(stripe.reads).toBe(0);
      expect(logger.warn).toHaveBeenCalledWith(
        expect.stringContaining("Could not tell every server"),
      );
    });

    it("is not asked for by a check waiting on an admission check's refusal: it reads the refusal through", async () => {
      const noCard: ObjectID = addProject("no-card", 1);
      const server: Service = new Service();

      // Added in Stripe's own dashboard: only a read-through finds it.
      stripe.cards.set(projects.row(noCard).paymentProviderCustomerId, true);

      const admission: Promise<boolean> = server.canUsePayAsYouGo(
        noCard,
        ADMISSION,
      );
      const billingPageGate: Promise<boolean> = server.canUsePayAsYouGo(noCard);

      await expect(admission).resolves.toBe(false);
      await expect(billingPageGate).resolves.toBe(true);
      expect(stripe.reads).toBe(1);
    });
  });
});

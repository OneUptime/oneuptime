import { describe, expect, test } from "@jest/globals";
import { AddressCheckStore } from "../../../../Server/Utils/Network/AddressCheckStore";
import { NetworkCheckCache } from "../../../../Server/Utils/Network/NetworkCheckStore";
import AddressCheckUtil, {
  ADDRESS_CHECK_KEEP_FOR_MS,
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
} from "../../../../Types/InstallationHealth/AddressCheck";

/*
 * WHAT THE LAST ADDRESS CHECK FOUND, KEPT FOR A DAY (#12976).
 *
 * The check runs only when someone asks: `npm run doctor`, diagnose.sh,
 * Admin > Health > Network & domains. What it found is kept in Valkey for
 * a day, for every App server and for the live updates finding, which
 * names the proxy it found; and in the process too, for when Valkey cannot
 * be reached. Reading never runs a check, and two requests for one at once
 * share the one run, which sends 55 MB through the proxy.
 */

const CHECKED_AT: number = Date.parse("2026-12-06T10:00:00.000Z");

const RESULT: AddressCheckResult = {
  checkedAt: new Date(CHECKED_AT).toISOString(),
  address: "https://oneuptime.example.com",
  proxy: AddressCheckProxy.Nginx,
  server: "nginx/1.24.0",
  proxyHeaders: [],
  forwardedForCount: 2,
  steps: [
    AddressCheckUtil.stepOf({
      step: AddressCheckStep.WebSocket,
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.UpgradeDropped,
      status: 400,
    }),
  ],
};

class FakeCache implements NetworkCheckCache {
  public value: string | null = null;
  public expiresInSeconds: number | null = null;
  public isBroken: boolean = false;

  public async get(): Promise<string | null> {
    if (this.isBroken) {
      throw new Error("Valkey is gone");
    }

    return this.value;
  }

  public async set(value: string, expiresInSeconds: number): Promise<void> {
    if (this.isBroken) {
      throw new Error("Valkey is gone");
    }

    this.value = value;
    this.expiresInSeconds = expiresInSeconds;
  }
}

const storeOn: (
  cache: FakeCache | null,
  at?: () => number,
) => AddressCheckStore = (
  cache: FakeCache | null,
  at: () => number = (): number => {
    return CHECKED_AT + 1000;
  },
): AddressCheckStore => {
  return new AddressCheckStore((): FakeCache | null => {
    return cache;
  }, at);
};

describe("what the address check found, kept", () => {
  test("goes to Valkey for a day, and every App server reads it back", async () => {
    const cache: FakeCache = new FakeCache();

    await storeOn(cache).save(RESULT);

    expect(cache.expiresInSeconds).toBe(ADDRESS_CHECK_KEEP_FOR_MS / 1000);
    expect(await storeOn(cache).read()).toEqual(RESULT);
  });

  test("past a day it is not shown", async () => {
    const cache: FakeCache = new FakeCache();
    const later: AddressCheckStore = storeOn(cache, (): number => {
      return CHECKED_AT + ADDRESS_CHECK_KEEP_FOR_MS + 1000;
    });

    await later.save(RESULT);

    expect(await later.read()).toBeNull();
  });

  test("without Valkey, or with a Valkey that fails, this App server keeps its own", async () => {
    const alone: AddressCheckStore = storeOn(null);

    expect(await alone.read()).toBeNull();
    await alone.save(RESULT);
    expect(await alone.read()).toEqual(RESULT);

    const cache: FakeCache = new FakeCache();
    const broken: AddressCheckStore = storeOn(cache);

    cache.isBroken = true;
    await broken.save(RESULT);
    expect(await broken.read()).toEqual(RESULT);
  });

  test("what Valkey holds that is not a check is not read", async () => {
    const cache: FakeCache = new FakeCache();

    cache.value = "{not json";
    expect(await storeOn(cache).read()).toBeNull();

    cache.value = JSON.stringify({ checkedAt: "never" });
    expect(await storeOn(cache).read()).toBeNull();
  });

  test("runs a check only when asked, and two asks at once share the one run", async () => {
    const cache: FakeCache = new FakeCache();
    const store: AddressCheckStore = storeOn(cache);
    let runs: number = 0;
    let finish: (result: AddressCheckResult) => void = (): void => {
      // Set below.
    };
    const check: () => Promise<AddressCheckResult> =
      (): Promise<AddressCheckResult> => {
        runs++;
        return new Promise<AddressCheckResult>(
          (resolve: (result: AddressCheckResult) => void) => {
            finish = resolve;
          },
        );
      };

    expect(await store.read()).toBeNull();
    expect(runs).toBe(0);

    const first: Promise<AddressCheckResult> = store.run(check);
    const second: Promise<AddressCheckResult> = store.run(check);

    finish(RESULT);

    expect(await first).toEqual(RESULT);
    expect(await second).toEqual(RESULT);
    expect(runs).toBe(1);
    expect(await store.read()).toEqual(RESULT);

    // Once it is done, the next ask runs again.
    const third: Promise<AddressCheckResult> = store.run(check);

    finish({ ...RESULT, proxy: null });

    expect((await third).proxy).toBeNull();
    expect(runs).toBe(2);
  });
});

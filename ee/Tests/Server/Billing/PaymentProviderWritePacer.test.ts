import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The daily usage report used to sleep 100 ms after every plan of every
 * project, whether the plan wrote to Stripe or not (#12340). Only a write
 * waits now, and only for the one before it.
 */

const mockSleeps: Array<number> = [];

jest.mock("Common/Types/Sleep", () => {
  return {
    __esModule: true,
    default: {
      sleep: async (ms: number): Promise<void> => {
        mockSleeps.push(ms);
      },
    },
  };
});

import PaymentProviderWritePacer from "../../../Server/Billing/PaymentProviderWritePacer";

describe("PaymentProviderWritePacer", () => {
  let now: number;

  beforeEach(() => {
    mockSleeps.length = 0;
    now = 1_000_000;
  });

  const makePacer: (minIntervalMs: number) => PaymentProviderWritePacer = (
    minIntervalMs: number,
  ): PaymentProviderWritePacer => {
    return new PaymentProviderWritePacer({
      minIntervalMs: minIntervalMs,
      now: (): number => {
        return now;
      },
    });
  };

  test("never sleeps when nothing is written", () => {
    makePacer(100);

    expect(mockSleeps).toEqual([]);
  });

  test("the first write never waits", async () => {
    await makePacer(100).beforeWrite();

    expect(mockSleeps).toEqual([]);
  });

  test("a write right after another waits out the rest of the interval", async () => {
    const pacer: PaymentProviderWritePacer = makePacer(100);

    await pacer.beforeWrite();
    now += 30;
    await pacer.beforeWrite();

    expect(mockSleeps).toEqual([70]);
  });

  test("a write once the interval has gone by does not wait", async () => {
    const pacer: PaymentProviderWritePacer = makePacer(100);

    await pacer.beforeWrite();
    now += 100;
    await pacer.beforeWrite();
    now += 250;
    await pacer.beforeWrite();

    expect(mockSleeps).toEqual([]);
  });

  test("writes asked for at once each take their own slot", async () => {
    const pacer: PaymentProviderWritePacer = makePacer(100);

    await Promise.all([
      pacer.beforeWrite(),
      pacer.beforeWrite(),
      pacer.beforeWrite(),
    ]);

    expect(mockSleeps).toEqual([100, 200]);
  });

  test("no interval: never sleeps", async () => {
    const pacer: PaymentProviderWritePacer = makePacer(0);

    await pacer.beforeWrite();
    await pacer.beforeWrite();

    expect(mockSleeps).toEqual([]);
  });
});

import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * #12441: THE CLOUD OVERVIEW'S NEEDS ATTENTION CARD READS AGAIN EVERY MINUTE
 * ONLY WHILE ITS TAB IS SHOWN.
 *
 * Its minute ran on a setInterval of its own, on and on in a tab left
 * hidden - a cloud's Overview is a page people leave open - in step across
 * tabs opened together. It now runs on useVisibilityAwareInterval. Drawn
 * for real, with only ModelAPI stood in for, it reads:
 *
 *   - when drawn, and a minute later, and every minute after;
 *   - nothing while its tab is hidden; once when it is shown again, and a
 *     minute after that;
 *   - nothing more while a read outlasts the minute;
 *
 * and only the newest read lands: an answer to a read asked before the
 * page refreshed, or before the card went away, tells nobody.
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (error: unknown) => {
        return (
          ((error as { message?: unknown } | null)?.message as string) ||
          "Could not load"
        );
      },
    },
  };
});

import CloudAttentionCard, {
  CLOUD_ATTENTION_REFRESH_MS,
  CloudAttention,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudAttentionCard";

const MINUTE: number = 60_000;

// What the server answers: no resource listed, `count` of them found.
function answerCount(count: number): Promise<unknown> {
  return Promise.resolve({ data: [], count: count });
}

// Reads that wait until the test lets them answer, each with its count.
const held: Array<() => void> = [];

function holdReads(count: number): void {
  getListMock.mockImplementation(() => {
    return new Promise((resolve: (value: unknown) => void) => {
      held.push(() => {
        resolve({ data: [], count: count });
      });
    });
  });
}

async function releaseHeld(): Promise<void> {
  await act(async () => {
    for (const release of held.splice(0)) {
      release();
    }
  });
}

let found: Array<number> = [];

function onLoaded(attention: CloudAttention): void {
  found.push(attention.total);
}

function card(refreshToken: number): React.ReactElement {
  return (
    <MemoryRouter>
      <CloudAttentionCard
        query={{}}
        refreshToken={refreshToken}
        onLoaded={onLoaded}
      />
    </MemoryRouter>
  );
}

async function draw(): Promise<ReturnType<typeof render>> {
  let rendered: ReturnType<typeof render> | null = null;
  await act(async () => {
    rendered = render(card(0));
  });
  return rendered!;
}

beforeEach(() => {
  jest.useFakeTimers();
  tickOnTheInterval();
  getListMock.mockReset();
  getListMock.mockImplementation(() => {
    return answerCount(0);
  });
  held.length = 0;
  found = [];
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("the Cloud overview's Needs attention card", () => {
  test("reads when drawn, again a minute later, and every minute after", async () => {
    await draw();
    expect(getListMock).toHaveBeenCalledTimes(1);

    await advance(MINUTE - 1_000);
    expect(getListMock).toHaveBeenCalledTimes(1);
    await advance(1_000);
    expect(getListMock).toHaveBeenCalledTimes(2);

    await advance(MINUTE);
    expect(getListMock).toHaveBeenCalledTimes(3);
    expect(CLOUD_ATTENTION_REFRESH_MS).toBe(MINUTE);
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again a minute later", async () => {
    await draw();
    expect(getListMock).toHaveBeenCalledTimes(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE);
    expect(getListMock).toHaveBeenCalledTimes(1);

    getListMock.mockImplementation(() => {
      return answerCount(3);
    });
    await setTabVisibility("visible");
    expect(getListMock).toHaveBeenCalledTimes(2);
    expect(found).toEqual([0, 3]);

    await advance(MINUTE - 1_000);
    expect(getListMock).toHaveBeenCalledTimes(2);
    await advance(1_000);
    expect(getListMock).toHaveBeenCalledTimes(3);
  });

  test("a read that outlasts the minute is left to land: no read starts on top of it", async () => {
    await draw();

    holdReads(2);
    await advance(MINUTE);
    expect(getListMock).toHaveBeenCalledTimes(2);

    // Three minutes go by while it runs: not a read among them.
    await advance(3 * MINUTE);
    expect(getListMock).toHaveBeenCalledTimes(2);

    getListMock.mockImplementation(() => {
      return answerCount(4);
    });
    await releaseHeld();
    expect(found).toEqual([0, 2]);

    // The next minute reads once more, not the three it skipped.
    await advance(MINUTE);
    expect(getListMock).toHaveBeenCalledTimes(3);
    expect(found).toEqual([0, 2, 4]);
  });

  test("only the newest read lands: a minute's read that answers after the page refreshed tells nobody", async () => {
    const rendered: ReturnType<typeof render> = await draw();

    holdReads(1);
    await advance(MINUTE);
    expect(held).toHaveLength(1);

    // The page refreshes while the minute's read runs, and its read answers first.
    getListMock.mockImplementation(() => {
      return answerCount(5);
    });
    await act(async () => {
      rendered.rerender(card(1));
    });
    expect(found).toEqual([0, 5]);

    await releaseHeld();
    expect(found).toEqual([0, 5]);
  });

  test("a read that answers after the card went away tells nobody", async () => {
    const rendered: ReturnType<typeof render> = await draw();

    holdReads(7);
    await advance(MINUTE);
    expect(held).toHaveLength(1);

    rendered.unmount();
    await releaseHeld();
    expect(found).toEqual([0]);

    // Nor does it read again.
    await advance(10 * MINUTE);
    expect(getListMock).toHaveBeenCalledTimes(2);
  });
});

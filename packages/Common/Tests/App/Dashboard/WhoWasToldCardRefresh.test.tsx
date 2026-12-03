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
import type { SpyInstance } from "jest-mock";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import fs from "fs";
import path from "path";
import WhoWasToldCard from "../../../../App/FeatureSet/Dashboard/src/Components/WhoWasTold/WhoWasToldCard";
import WhoWasToldApi from "../../../../App/FeatureSet/Dashboard/src/Components/WhoWasTold/WhoWasToldApi";
import {
  WHO_WAS_TOLD_FIRST_MINUTES_IN_MS,
  WHO_WAS_TOLD_LATER_REFRESH_INTERVAL_IN_MS,
  WHO_WAS_TOLD_REFRESH_INTERVAL_IN_MS,
  WhoWasToldResult,
  buildWhoWasTold,
  getWhoWasToldRefreshInterval,
} from "../../../Types/Notification/WhoWasTold";
import ObjectID from "../../../Types/ObjectID";
import { OnCallTestPageRecordKind } from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import { setOpenLiveConnection } from "../../../UI/Utils/LiveConnection";
import ProjectUtil from "../../../UI/Utils/Project";
import type Realtime from "../../../UI/Utils/Realtime";

/*
 * WHO WAS TOLD, READ AGAIN FOR ITS OWN RECORD AND AT A CALMER PACE (#12435).
 *
 * An open incident's or alert's Who Was Told card read its answer again -
 * some twenty queries of the notification logs - whenever ANY incident (or
 * alert) of the project changed, at most every 5 seconds, and every 15
 * seconds on its own for as long as the record was open. In an incident
 * storm that is up to 16 reads a minute for every open page of every
 * incident, for changes that cannot change what the card shows.
 *
 * Now it hears its own record alone, in the record's own room, and reads on
 * its own every 15 seconds for the record's first 5 minutes - when its pages
 * go out, are delivered and answered - and once a minute after them, for as
 * long as it is open: a later escalation or a repeat page announces nothing.
 *
 * The live connection is faked where the app keeps it (LiveConnection), and
 * delivers an announcement as the server does (Realtime.deliver): to the
 * kind's room in the project, and to the record's own room.
 */

const PROJECT_ID: string = "12435000-0000-4000-8000-000000000001";
const INCIDENT_ID: string = "12435000-0000-4000-8000-000000000002";
const OTHER_INCIDENT_ID: string = "12435000-0000-4000-8000-000000000003";
const ALERT_ID: string = "12435000-0000-4000-8000-000000000004";
const OTHER_ALERT_ID: string = "12435000-0000-4000-8000-000000000005";

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;

interface FakeSubscription {
  modelName: string;
  eventType: string;
  tenantId: string;
  modelId?: string | undefined;
  onEvent: (modelId: ObjectID) => void;
  isStopped: boolean;
}

const subscriptions: Array<FakeSubscription> = [];

const fakeConnection: {
  listenToModelEvent: (
    listen: {
      modelType: { name: string };
      eventType: ModelEventType;
      tenantId: ObjectID;
      modelId?: ObjectID | undefined;
    },
    onEvent: (modelId: ObjectID) => void,
  ) => () => void;
} = {
  listenToModelEvent: (
    listen: {
      modelType: { name: string };
      eventType: ModelEventType;
      tenantId: ObjectID;
      modelId?: ObjectID | undefined;
    },
    onEvent: (modelId: ObjectID) => void,
  ): (() => void) => {
    const subscription: FakeSubscription = {
      modelName: listen.modelType.name,
      eventType: listen.eventType,
      tenantId: listen.tenantId.toString(),
      modelId: listen.modelId?.toString(),
      onEvent: onEvent,
      isStopped: false,
    };

    subscriptions.push(subscription);

    return (): void => {
      subscription.isStopped = true;
    };
  },
};

const active: () => Array<FakeSubscription> = (): Array<FakeSubscription> => {
  return subscriptions.filter((subscription: FakeSubscription): boolean => {
    return !subscription.isStopped;
  });
};

/*
 * A record of the project changed, delivered as the server delivers it: to
 * whoever listens to the kind's room for that kind of change, and to
 * whoever listens to the record's own room, whatever the change.
 */
const announce: (data: {
  modelName: string;
  modelId: string;
  eventType?: ModelEventType;
}) => void = (data: {
  modelName: string;
  modelId: string;
  eventType?: ModelEventType;
}): void => {
  const eventType: ModelEventType = data.eventType || ModelEventType.Update;

  act((): void => {
    for (const subscription of active()) {
      if (
        subscription.tenantId !== PROJECT_ID ||
        subscription.modelName !== data.modelName
      ) {
        continue;
      }

      const isKindRoom: boolean =
        !subscription.modelId && subscription.eventType === eventType;
      const isRecordRoom: boolean =
        subscription.modelId?.toLowerCase() === data.modelId.toLowerCase();

      if (isKindRoom || isRecordRoom) {
        subscription.onEvent(new ObjectID(data.modelId));
      }
    }
  });
};

const advance: (ms: number) => Promise<void> = async (
  ms: number,
): Promise<void> => {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(ms);
    await Promise.resolve();
  });
};

const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async (): Promise<void> => {
    await Promise.resolve();
    await Promise.resolve();
  });
};

function emptyAnswer(recordKind: OnCallTestPageRecordKind): WhoWasToldResult {
  return buildWhoWasTold({
    recordKind: recordKind,
    recordId:
      recordKind === OnCallTestPageRecordKind.Alert ? ALERT_ID : INCIDENT_ID,
    checkedAt: NOW.toISOString(),
    runs: [],
    steps: [],
    logs: [],
    hiddenNotificationCount: 0,
    hiddenRunCount: 0,
    isTruncated: false,
  });
}

let get: SpyInstance<typeof WhoWasToldApi.get>;

const reads: () => number = (): number => {
  return get.mock.calls.length;
};

function card(props: {
  recordKind?: OnCallTestPageRecordKind;
  isLive?: boolean;
  recordCreatedAt?: Date | undefined;
}): React.ReactElement {
  const recordKind: OnCallTestPageRecordKind =
    props.recordKind || OnCallTestPageRecordKind.Incident;

  return (
    <MemoryRouter>
      <WhoWasToldCard
        recordKind={recordKind}
        recordId={
          new ObjectID(
            recordKind === OnCallTestPageRecordKind.Alert
              ? ALERT_ID
              : INCIDENT_ID,
          )
        }
        isLive={props.isLive ?? true}
        recordCreatedAt={props.recordCreatedAt}
      />
    </MemoryRouter>
  );
}

// The card, drawn and its first read in.
async function renderCard(props: {
  recordKind?: OnCallTestPageRecordKind;
  isLive?: boolean;
  recordCreatedAt?: Date | undefined;
}): Promise<ReturnType<typeof render>> {
  const rendered: ReturnType<typeof render> = render(card(props));
  await settle();
  return rendered;
}

const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() - minutes * MINUTE);
};

beforeEach(() => {
  jest.useFakeTimers({ now: NOW });
  subscriptions.length = 0;
  setOpenLiveConnection(fakeConnection as unknown as typeof Realtime);

  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID) as never);

  get = jest
    .spyOn(WhoWasToldApi, "get")
    .mockImplementation(
      (data: {
        recordKind: OnCallTestPageRecordKind;
      }): Promise<WhoWasToldResult> => {
        return Promise.resolve(emptyAnswer(data.recordKind));
      },
    );

  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return "visible";
    },
  });
});

afterEach(() => {
  cleanup();
  setOpenLiveConnection(null as unknown as typeof Realtime);
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("the pace, worked out (getWhoWasToldRefreshInterval)", () => {
  test("every 15 seconds for a record's first 5 minutes, once a minute after them", () => {
    expect(WHO_WAS_TOLD_REFRESH_INTERVAL_IN_MS).toBe(15 * SECOND);
    expect(WHO_WAS_TOLD_FIRST_MINUTES_IN_MS).toBe(5 * MINUTE);
    expect(WHO_WAS_TOLD_LATER_REFRESH_INTERVAL_IN_MS).toBe(MINUTE);

    const pace: (createdAt: Date | undefined) => number = (
      createdAt: Date | undefined,
    ): number => {
      return getWhoWasToldRefreshInterval({ createdAt: createdAt, now: NOW });
    };

    expect(pace(NOW)).toBe(15 * SECOND);
    expect(pace(new Date(NOW.getTime() - 5 * MINUTE + 1))).toBe(15 * SECOND);
    expect(pace(minutesAgo(5))).toBe(MINUTE);
    expect(pace(minutesAgo(90))).toBe(MINUTE);
  });

  test("a record whose creation is not known yet is read as a new one", () => {
    expect(getWhoWasToldRefreshInterval({ now: NOW })).toBe(15 * SECOND);
  });

  test("a test's own paces stand in for both", () => {
    expect(
      getWhoWasToldRefreshInterval({
        createdAt: NOW,
        now: NOW,
        intervalInMs: 20,
        laterIntervalInMs: 80,
      }),
    ).toBe(20);
    expect(
      getWhoWasToldRefreshInterval({
        createdAt: minutesAgo(6),
        now: NOW,
        intervalInMs: 20,
        laterIntervalInMs: 80,
      }),
    ).toBe(80);
  });
});

describe("an open incident's card hears its own incident alone", () => {
  test("it listens in the incident's own room, and in no room of the project's incidents", async () => {
    await renderCard({ recordCreatedAt: minutesAgo(30) });

    expect(
      active().map((subscription: FakeSubscription) => {
        return {
          modelName: subscription.modelName,
          tenantId: subscription.tenantId,
          modelId: subscription.modelId,
        };
      }),
    ).toEqual([
      { modelName: "Incident", tenantId: PROJECT_ID, modelId: INCIDENT_ID },
    ]);
  });

  test("a storm of other incidents' changes reads nothing; its own change reads at once", async () => {
    await renderCard({ recordCreatedAt: minutesAgo(30) });
    expect(reads()).toBe(1);

    for (let index: number = 0; index < 100; index++) {
      announce({ modelName: "Incident", modelId: OTHER_INCIDENT_ID });
      announce({
        modelName: "Incident",
        modelId: OTHER_INCIDENT_ID,
        eventType: ModelEventType.Create,
      });
    }
    await settle();

    expect(reads()).toBe(1);

    // Acknowledged, say: its own change.
    announce({ modelName: "Incident", modelId: INCIDENT_ID });
    await settle();

    expect(reads()).toBe(2);
  });

  test("an alert's card hears its own alert, not the project's other alerts", async () => {
    await renderCard({
      recordKind: OnCallTestPageRecordKind.Alert,
      recordCreatedAt: minutesAgo(30),
    });

    expect(
      active().map((subscription: FakeSubscription): string => {
        return `${subscription.modelName}:${subscription.modelId}`;
      }),
    ).toEqual([`Alert:${ALERT_ID}`]);

    announce({ modelName: "Alert", modelId: OTHER_ALERT_ID });
    await settle();
    expect(reads()).toBe(1);

    announce({ modelName: "Alert", modelId: ALERT_ID });
    await settle();
    expect(reads()).toBe(2);
  });

  test("a resolved record listens to nothing, and is not read again on its own", async () => {
    await renderCard({ isLive: false, recordCreatedAt: NOW });

    expect(active()).toHaveLength(0);

    await advance(10 * MINUTE);

    expect(reads()).toBe(1);
  });
});

describe("an open record's card reads on its own at the record's pace", () => {
  test("a new incident: every 15 seconds for its first 5 minutes, then once a minute", async () => {
    await renderCard({ recordCreatedAt: NOW });
    expect(reads()).toBe(1);

    // Its first 15 seconds: a page that went out shows within them.
    await advance(15 * SECOND);
    expect(reads()).toBe(2);

    // Its first 5 minutes: 20 reads on its own.
    await advance(5 * MINUTE - 15 * SECOND);
    expect(reads()).toBe(21);

    // The 10 minutes after them: one a minute.
    await advance(10 * MINUTE);
    expect(reads()).toBe(31);
  });

  test("an incident older than 5 minutes is read at most once a minute while open", async () => {
    await renderCard({ recordCreatedAt: minutesAgo(45) });

    await advance(59 * SECOND);
    expect(reads()).toBe(1);

    await advance(SECOND);
    expect(reads()).toBe(2);

    await advance(30 * MINUTE - MINUTE);
    expect(reads()).toBe(31);
  });

  test("an incident in its fourth minute: every 15 seconds until its fifth is out, then once a minute", async () => {
    await renderCard({ recordCreatedAt: minutesAgo(4) });

    await advance(MINUTE);
    expect(reads()).toBe(5);

    await advance(MINUTE);
    expect(reads()).toBe(6);
  });

  test("a record whose creation is not known yet is read every 15 seconds, and at the record's pace once it is", async () => {
    const rendered: ReturnType<typeof render> = await renderCard({
      recordCreatedAt: undefined,
    });

    await advance(MINUTE);
    expect(reads()).toBe(5);

    // The page read the record: it was created long ago.
    rendered.rerender(card({ recordCreatedAt: minutesAgo(60) }));
    await settle();

    // The read already waiting comes, then one a minute.
    await advance(15 * SECOND);
    expect(reads()).toBe(6);

    await advance(45 * SECOND);
    expect(reads()).toBe(6);

    await advance(15 * SECOND);
    expect(reads()).toBe(7);
  });

  test("its own change still reads at once at the slow pace", async () => {
    await renderCard({ recordCreatedAt: minutesAgo(30) });

    await advance(20 * SECOND);
    expect(reads()).toBe(1);

    announce({ modelName: "Incident", modelId: INCIDENT_ID });
    await settle();

    expect(reads()).toBe(2);
  });

  test("nothing is left behind once the card has gone", async () => {
    const rendered: ReturnType<typeof render> = await renderCard({
      recordCreatedAt: NOW,
    });

    rendered.unmount();

    expect(active()).toHaveLength(0);

    await advance(10 * MINUTE);
    expect(reads()).toBe(1);
  });
});

describe("the pages hand the card when the record was created", () => {
  const DASHBOARD: string = path.join(
    __dirname,
    "../../../../App/FeatureSet/Dashboard/src",
  );

  const read: (file: string) => string = (file: string): string => {
    return fs.readFileSync(path.join(DASHBOARD, file), "utf8");
  };

  test("an incident's: when it was created, which its declared time need not be", () => {
    const page: string = read("Pages/Incidents/View/Index.tsx");

    expect(page).toMatch(/createdAt: true,/);
    expect(page).toContain(
      "setIncidentCreatedAt(incident?.createdAt || undefined);",
    );
    expect(page).toMatch(
      /<WhoWasToldCard[^>]*recordCreatedAt=\{incidentCreatedAt\}/,
    );
  });

  test("an alert's: when it was created", () => {
    const page: string = read("Pages/Alerts/View/Index.tsx");

    expect(page).toContain("setAlertStartedAt(alert?.createdAt || undefined);");
    expect(page).toMatch(
      /<WhoWasToldCard[^>]*recordCreatedAt=\{alertStartedAt\}/,
    );
  });
});

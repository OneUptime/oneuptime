import CreateChainsInFlight from "../../../Server/Utils/CreateChainsInFlight";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import { NotificationTriggerType } from "../../../Server/Utils/Telemetry/NotificationDeliveryMetrics";
import ObjectID from "../../../Types/ObjectID";
import CreatedRecordWorld, {
  ALERT_EPISODE_ID,
} from "./WorkspaceRules/CreatedRecordWorld";
import {
  ALERT_ID,
  INCIDENT_EPISODE_ID,
  INCIDENT_ID,
  PROJECT_ID,
} from "./WorkspaceRules/WorkspaceRuleWorld";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * A NEW INCIDENT'S, ALERT'S OR EPISODE'S CREATE CHAIN IS KEPT WHILE IT RUNS,
 * SO A SERVER SHUTTING DOWN WAITS FOR ITS PAGES (CreateChainsInFlight).
 *
 * Each service's real create hook (onCreateSuccess) is driven here, its
 * steps stood in by the created record world, and its chain held at its
 * first state - before its on-call pages. The create has returned by then,
 * as it does for the person or the queue job that made the record; the
 * chain is still running, and a shutdown's wait for the chains does not end
 * until it has paged and finished.
 */

interface Deferred {
  promise: Promise<void>;
  release: () => void;
}

function deferred(): Deferred {
  let release: () => void = (): void => {};

  const promise: Promise<void> = new Promise<void>((resolve: () => void) => {
    release = resolve;
  });

  return {
    promise: promise,
    release: (): void => {
      release();
    },
  };
}

async function until(condition: () => boolean): Promise<void> {
  for (let i: number = 0; i < 500 && !condition(); i++) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  }

  expect(condition()).toBe(true);
}

interface Kind {
  name: string;
  create: (world: CreatedRecordWorld) => Promise<void>;
  type: NotificationTriggerType;
  id: ObjectID;
}

const KINDS: Array<Kind> = [
  {
    name: "incident",
    create: (world: CreatedRecordWorld): Promise<void> => {
      return world.createIncident();
    },
    type: NotificationTriggerType.Incident,
    id: INCIDENT_ID,
  },
  {
    name: "alert",
    create: (world: CreatedRecordWorld): Promise<void> => {
      return world.createAlert();
    },
    type: NotificationTriggerType.Alert,
    id: ALERT_ID,
  },
  {
    name: "incident episode",
    create: (world: CreatedRecordWorld): Promise<void> => {
      return world.createIncidentEpisode();
    },
    type: NotificationTriggerType.IncidentEpisode,
    id: INCIDENT_EPISODE_ID,
  },
  {
    name: "alert episode",
    create: (world: CreatedRecordWorld): Promise<void> => {
      return world.createAlertEpisode();
    },
    type: NotificationTriggerType.AlertEpisode,
    id: ALERT_EPISODE_ID,
  },
];

let world: CreatedRecordWorld;

beforeEach(() => {
  (CreateChainsInFlight as unknown as { chains: Set<unknown> }).chains.clear();

  // The real coordinator is never asked to run here.
  jest
    .spyOn(GracefulShutdown, "registerHandler")
    .mockImplementation((): void => {
      // Not wired to the process in a test.
    });

  world = new CreatedRecordWorld();
  world.install();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(KINDS)("a new $name", (kind: Kind) => {
  test("its create chain is kept while it runs, and a shutdown's wait lasts until it has paged and finished", async () => {
    const firstState: Deferred = deferred();
    let isHeldAtFirstState: boolean = false;

    world.onFirstState = async (): Promise<void> => {
      isHeldAtFirstState = true;
      await firstState.promise;
    };

    const creating: Promise<void> = kind.create(world);

    await until((): boolean => {
      return isHeldAtFirstState;
    });

    // The chain runs on after the create: kept, with the record it is of.
    expect(CreateChainsInFlight.getRecordsInFlight()).toEqual([
      expect.objectContaining({
        type: kind.type,
        id: kind.id,
        projectId: PROJECT_ID,
      }),
    ]);
    expect(world.events).not.toContain("paging");

    let waitEnded: boolean | null = null;
    const waiting: Promise<void> = CreateChainsInFlight.waitForAll(60_000).then(
      (allFinished: boolean) => {
        waitEnded = allFinished;
      },
    );

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });

    // Still held before its pages: the wait goes on.
    expect(waitEnded).toBeNull();

    firstState.release();
    await waiting;

    expect(waitEnded).toBe(true);
    expect(world.events).toContain("paging");
    expect(CreateChainsInFlight.countInFlight()).toBe(0);

    await creating;
  });
});

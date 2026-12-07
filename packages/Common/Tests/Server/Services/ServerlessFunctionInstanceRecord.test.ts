import ServerlessFunctionInstanceService, {
  INSTANCE_RESIGHTING_WINDOW_MINUTES,
} from "../../../Server/Services/ServerlessFunctionInstanceService";
import logger from "../../../Server/Utils/Logger";
import RecordActorType from "../../../Types/Database/RecordActor";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * A SERVERLESS FUNCTION INSTANCE (faas.instance), RECORDED IN ONE STATEMENT
 * (#12387).
 *
 * Ingest records every warm environment of every function behind a 5-minute
 * maintenance fence for each, and a FaaS platform mints a new environment at
 * every cold start. recordInstance used to read the row, then update it
 * through the ORM's full update pipeline, or create it through the full
 * create pipeline: a read and a transaction of several statements to move
 * one timestamp. It is now one INSERT ... ON CONFLICT, pinned here; the
 * statement itself runs against Postgres in
 * ServerlessFunctionInstanceRecordPostgres.test.ts.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const FUNCTION_ID: ObjectID = ObjectID.generate();

// A Lambda environment's name, as the Lambda layer reports it.
const LAMBDA_INSTANCE: string =
  "2026/12/03/[$LATEST]2f399eb14537447da05ab2a2e39309de";

type Query = (sql: string, params: Array<unknown>) => Promise<unknown>;

let query: Mock<Query>;

beforeEach(() => {
  query = jest.fn<Query>();
  query.mockResolvedValue([]);

  jest
    .spyOn(ServerlessFunctionInstanceService, "getRepository")
    .mockReturnValue({ manager: { query: query } } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function record(instanceName: string = LAMBDA_INSTANCE): Promise<void> {
  return ServerlessFunctionInstanceService.recordInstance({
    projectId: PROJECT_ID,
    serverlessFunctionId: FUNCTION_ID,
    instanceName: instanceName,
  });
}

function sentStatement(): string {
  return query.mock.calls[0]![0];
}

function sentParameters(): Array<unknown> {
  return query.mock.calls[0]![1];
}

describe("ServerlessFunctionInstanceService.recordInstance", () => {
  test("is one statement, with no read and no write through the ORM", async () => {
    const findOneBy: SpyInstance<
      typeof ServerlessFunctionInstanceService.findOneBy
    > = jest.spyOn(ServerlessFunctionInstanceService, "findOneBy");
    const updateOneById: SpyInstance<
      typeof ServerlessFunctionInstanceService.updateOneById
    > = jest.spyOn(ServerlessFunctionInstanceService, "updateOneById");
    const create: SpyInstance<typeof ServerlessFunctionInstanceService.create> =
      jest.spyOn(ServerlessFunctionInstanceService, "create");

    await record();

    expect(query).toHaveBeenCalledTimes(1);
    expect(findOneBy).not.toHaveBeenCalled();
    expect(updateOneById).not.toHaveBeenCalled();
    expect(create).not.toHaveBeenCalled();
  });

  test("makes the row at a first sighting, and moves lastSeenAt at a later one, on the table's unique index", async () => {
    await record();

    expect(sentStatement()).toMatch(
      /^\s*INSERT INTO "ServerlessFunctionInstance" AS i\s/,
    );
    expect(sentStatement()).toMatch(
      /ON CONFLICT \("projectId", "serverlessFunctionId", "instanceName"\)\s+DO UPDATE SET "lastSeenAt" = EXCLUDED\."lastSeenAt",/,
    );
  });

  test("a later sighting moves updatedAt and version on, as the ORM's update did, and nothing else", async () => {
    await record();

    const set: string = sentStatement()
      .split("DO UPDATE SET")[1]!
      .split("WHERE")[0]!;
    const columns: Array<string> = Array.from(
      set.matchAll(/"(\w+)" =/g),
      (match: RegExpMatchArray): string => {
        return match[1]!;
      },
    );

    expect(columns).toEqual(["lastSeenAt", "updatedAt", "version"]);
    expect(set).toMatch(/"version" = i\."version" \+ 1/);
  });

  test("writes nothing for a re-sighting within the window", async () => {
    await record();

    expect(sentStatement()).toMatch(
      /WHERE i\."lastSeenAt" < EXCLUDED\."lastSeenAt" - make_interval\(mins => \$6::int\)\s*$/,
    );
    expect(sentParameters()[5]).toBe(INSTANCE_RESIGHTING_WINDOW_MINUTES);
  });

  test("binds the project, the function, the name and the time it was seen", async () => {
    const before: number = Date.now();

    await record("instance-a");

    const parameters: Array<unknown> = sentParameters();

    expect(parameters[0]).toBe(PROJECT_ID.toString());
    expect(parameters[1]).toBe(FUNCTION_ID.toString());
    expect(parameters[2]).toBe("instance-a");
    expect(parameters[3]).toBeInstanceOf(Date);
    expect((parameters[3] as Date).getTime()).toBeGreaterThanOrEqual(before);
    expect((parameters[3] as Date).getTime()).toBeLessThanOrEqual(Date.now());
  });

  test("a new row is stamped as the ORM's create stamped it: version 1, created by OneUptime itself", async () => {
    await record();

    expect(sentStatement()).toMatch(
      /\("projectId", "serverlessFunctionId", "instanceName", "lastSeenAt",\s+"version", "createdByActorType"\)\s+VALUES \(\$1, \$2, \$3, \$4, 1, \$5\)/,
    );
    expect(sentParameters()[4]).toBe(RecordActorType.System);
  });

  test("a Lambda environment's name goes as it is", async () => {
    await record();

    expect(sentParameters()[2]).toBe(LAMBDA_INSTANCE);
  });

  /*
   * The create refused a name over the column's 100 characters, so such an
   * instance was never listed. Clamped, as every value harvested from
   * telemetry is (truncateStringColumnsToMaxLength).
   */
  test("clamps a name longer than its column, instead of losing the instance", async () => {
    const longName: string = "0".repeat(60) + "a".repeat(60);

    await record(longName);

    expect(sentParameters()[2]).toBe(longName.substring(0, 100));
  });

  test("never fails ingest: a failure is logged and swallowed", async () => {
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((() => {
        return undefined;
      }) as never);
    query.mockRejectedValue(new Error("connection terminated"));

    await expect(record()).resolves.toBeUndefined();

    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]![0])).toContain("connection terminated");
  });

  /*
   * The window holds back only the sightings a fence that lets more through
   * would add: every one the 5-minute fence (300-375 s) lets through still
   * writes, and a live instance never ages out for it.
   */
  test("the window is below the ingest fence's 5 minutes, and far inside the stale threshold", () => {
    expect(INSTANCE_RESIGHTING_WINDOW_MINUTES).toBeGreaterThan(0);
    expect(INSTANCE_RESIGHTING_WINDOW_MINUTES).toBeLessThan(5);
    expect(INSTANCE_RESIGHTING_WINDOW_MINUTES * 2).toBeLessThan(
      ServerlessFunctionInstanceService.getStaleThresholdMinutes(),
    );
  });
});

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import RunnerIngressAPI from "../../FeatureSet/Runbook/API/RunnerIngress";
import Runner from "Common/Models/DatabaseModels/Runner";
import RaisedLogLevelStore from "Common/Server/Utils/RaisedLogLevelStore";
import {
  RAISED_LOG_LEVEL_ANSWER_FIELD,
  RaisedLogLevel,
  RaisedLogLevelService,
} from "Common/Types/AdminDashboard/RaisedLogLevel";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * THE GLOBAL RUNNER'S RAISED LOG LEVEL (#12835): while a master admin has
 * raised it in OneUptime Health > Diagnostic Logs, the global Runner's
 * heartbeat is answered with the raise, and the Runner logs at it until it
 * ends. A project's own Runner is never told: its project runs it.
 */

const RAISE: RaisedLogLevel = {
  service: RaisedLogLevelService.Runner,
  level: "DEBUG",
  raisedAt: "2026-12-04T10:00:00.000Z",
  until: "2026-12-04T10:15:00.000Z",
  raisedByUserId: "admin-1",
};

let raise: RaisedLogLevel | null;

const runnerOf: (isGlobalRunner: boolean) => Runner = (
  isGlobalRunner: boolean,
): Runner => {
  const runner: Runner = new Runner();
  runner.id = ObjectID.generate();
  runner.isGlobalRunner = isGlobalRunner;
  runner.canRunRunbooks = true;
  return runner;
};

beforeEach(() => {
  raise = RAISE;

  jest
    .spyOn(RaisedLogLevelStore, "getRaise")
    .mockImplementation(
      (service: RaisedLogLevelService): RaisedLogLevel | null => {
        return service === RaisedLogLevelService.Runner ? raise : null;
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the heartbeat's answer", () => {
  test("tells the global Runner its raised level, without who raised it", () => {
    const answer: JSONObject = RunnerIngressAPI.getHeartbeatAnswer(
      runnerOf(true),
    );

    expect(answer[RAISED_LOG_LEVEL_ANSWER_FIELD]).toEqual({
      ...RAISE,
      raisedByUserId: null,
    });
    expect(answer["isGlobalRunner"]).toBe(true);
  });

  test("tells a project's own Runner nothing", () => {
    expect(
      RunnerIngressAPI.getHeartbeatAnswer(runnerOf(false), {
        isPickedByACodeRepository: false,
      }),
    ).not.toHaveProperty(RAISED_LOG_LEVEL_ANSWER_FIELD);
  });

  test("with nothing raised, is the answer it was", () => {
    raise = null;

    expect(
      RunnerIngressAPI.getHeartbeatAnswer(runnerOf(true)),
    ).not.toHaveProperty(RAISED_LOG_LEVEL_ANSWER_FIELD);
  });
});

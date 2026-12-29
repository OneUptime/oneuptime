import "@testing-library/jest-dom";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import React, { FunctionComponent, ReactElement } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * WHERE THE READER MAY ADD AN OVERRIDE FROM ONE SCHEDULE, AS A PAGE KNOWS IT
 * (issue #16273; Dashboard/src/Components/OnCallPolicy/UserOverrides/
 * UseScheduleOverrideScopes).
 *
 * Somebody who may add anywhere is offered the schedule and every policy at
 * once, and the policies that use the schedule as soon as they are read.
 * For somebody whose permission covers only some schedules and policies the
 * server decides, and nothing is offered before it has answered, when it
 * could not, or when what it said was about another schedule.
 */

const PROJECT_ID: string = "1627b000-0000-4000-8000-000000000001";
const SECONDARY: string = "1627b000-0000-4000-8000-0000000000e1";
const PRIMARY: string = "1627b000-0000-4000-8000-0000000000e2";
const PAYMENTS: string = "1627b000-0000-4000-8000-0000000000d1";
const CHECKOUT: string = "1627b000-0000-4000-8000-0000000000d2";

const getListMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();
const shortcutMock: MockFunction = getJestMockFunction();

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the
 * consts, so they are dereferenced at call time.
 */
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return postMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): string => {
        return "1627b000-0000-4000-8000-000000000001";
      },
    },
  };
});

// How far the reader's permission reaches: GlobalUserOverrideShortcutLocks holds how it is read.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/GlobalUserOverrideLock",
  () => {
    return {
      __esModule: true,
      GlobalUserOverrideShortcutKind: {
        Global: "Global",
        Locked: "Locked",
        SomePolicies: "SomePolicies",
      },
      getGlobalUserOverrideShortcut: () => {
        return shortcutMock();
      },
    };
  },
);

import useScheduleOverrideScopes, {
  ScheduleOverrideScopes,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/UseScheduleOverrideScopes";
import { ScheduleOverrideScope } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/ScheduleOverrideScopes";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { UserOverrideScope } from "../../../Types/OnCallDutyPolicy/UserOverrideUtil";

const REASON: string = "You may add none here.";

function anywhere(): void {
  shortcutMock.mockReturnValue({ kind: "Global", reason: null });
}

function onSomeOnly(): void {
  shortcutMock.mockReturnValue({ kind: "SomePolicies", reason: REASON });
}

// An escalation rule that pages the schedule for a policy.
function rule(
  policyId: string,
  name: string,
): OnCallDutyPolicyEscalationRuleSchedule {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy._id = policyId;
  policy.name = name;

  const model: OnCallDutyPolicyEscalationRuleSchedule =
    new OnCallDutyPolicyEscalationRuleSchedule();
  model.onCallDutyPolicyId = new ObjectID(policyId);
  model.onCallDutyPolicy = policy;

  return model;
}

function answerWith(data: JSONObject): void {
  postMock.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
}

interface Deferred {
  promise: Promise<unknown>;
  resolve: (value: unknown) => void;
}

function defer(): Deferred {
  let resolve: (value: unknown) => void = (): void => {};
  const promise: Promise<unknown> = new Promise(
    (done: (value: unknown) => void) => {
      resolve = done;
    },
  );

  return { promise, resolve };
}

// Every answer the hook gave, in order, with what it says now last.
let seen: Array<ScheduleOverrideScopes> = [];

const Host: FunctionComponent<{ scheduleId: string | null }> = (props: {
  scheduleId: string | null;
}): ReactElement => {
  const addable: ScheduleOverrideScopes = useScheduleOverrideScopes(
    props.scheduleId,
  );

  seen.push(addable);

  return (
    <p data-testid="offered">
      {addable.scopes
        .map((scope: ScheduleOverrideScope): string => {
          return scope.policy ? scope.policy.name : scope.kind;
        })
        .join(", ")}
    </p>
  );
};

function now(): ScheduleOverrideScopes {
  return seen[seen.length - 1]!;
}

async function settle(): Promise<void> {
  await act(async (): Promise<void> => {});
}

const EVERYWHERE: string = `${UserOverrideScope.Schedule}, ${UserOverrideScope.Global}`;

beforeEach(() => {
  seen = [];
  getListMock.mockResolvedValue({
    data: [rule(PAYMENTS, "Payments"), rule(CHECKOUT, "Checkout")],
    count: 2,
    skip: 0,
    limit: 100,
  });
  answerWith({
    global: false,
    onCallDutyPolicyIds: [],
    onCallDutyPolicyScheduleIds: [],
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  postMock.mockReset();
  shortcutMock.mockReset();
});

describe("for somebody who may add overrides anywhere", () => {
  test("the schedule and every policy at once, then the policies that use it; the server is not asked", async () => {
    anywhere();

    render(<Host scheduleId={SECONDARY} />);

    expect(screen.getByTestId("offered")).toHaveTextContent(EVERYWHERE);
    expect(now()).toMatchObject({ lockedReason: null, isAsking: false });

    await waitFor(() => {
      expect(screen.getByTestId("offered")).toHaveTextContent(
        `${EVERYWHERE}, Payments, Checkout`,
      );
    });

    expect(postMock).not.toHaveBeenCalled();
    expect(getListMock).toHaveBeenCalledTimes(1);
    expect(getListMock.mock.calls[0]![0]).toMatchObject({
      modelType: OnCallDutyPolicyEscalationRuleSchedule,
    });
    expect(
      String(
        (
          getListMock.mock.calls[0]![0] as {
            query: { onCallDutyPolicyScheduleId: ObjectID };
          }
        ).query.onCallDutyPolicyScheduleId,
      ),
    ).toBe(SECONDARY);
  });

  test("policies that cannot be read leave the schedule and every policy to pick", async () => {
    anywhere();
    getListMock.mockRejectedValue(new Error("no answer"));

    render(<Host scheduleId={SECONDARY} />);
    await settle();

    expect(screen.getByTestId("offered")).toHaveTextContent(EVERYWHERE);
    expect(now()).toMatchObject({ lockedReason: null, isAsking: false });
  });

  test("a page that moves to another schedule never offers the first one's policies there", async () => {
    anywhere();

    const second: Deferred = defer();
    const { rerender } = render(<Host scheduleId={SECONDARY} />);

    await waitFor(() => {
      expect(screen.getByTestId("offered")).toHaveTextContent("Checkout");
    });

    getListMock.mockReturnValue(second.promise);
    rerender(<Host scheduleId={PRIMARY} />);
    await settle();

    expect(screen.getByTestId("offered")).toHaveTextContent(EVERYWHERE);
    expect(screen.getByTestId("offered")).not.toHaveTextContent("Checkout");

    await act(async (): Promise<void> => {
      second.resolve({
        data: [rule(CHECKOUT, "Checkout")],
        count: 1,
        skip: 0,
        limit: 100,
      });
    });

    expect(screen.getByTestId("offered")).toHaveTextContent(
      `${EVERYWHERE}, Checkout`,
    );
    expect(screen.getByTestId("offered")).not.toHaveTextContent("Payments");
  });
});

describe("for somebody whose permission covers only some schedules and policies", () => {
  test("locked until the server has answered, then what it allows", async () => {
    onSomeOnly();

    const answer: Deferred = defer();
    postMock.mockReturnValue(answer.promise);

    render(<Host scheduleId={SECONDARY} />);
    await settle();

    expect(now()).toEqual({
      scopes: [],
      lockedReason: REASON,
      isAsking: true,
    });

    await act(async (): Promise<void> => {
      answer.resolve(
        new HTTPResponse<JSONObject>(
          200,
          {
            global: false,
            onCallDutyPolicyIds: [CHECKOUT],
            onCallDutyPolicyScheduleIds: [SECONDARY],
          },
          {},
        ),
      );
    });

    expect(screen.getByTestId("offered")).toHaveTextContent(
      `${UserOverrideScope.Schedule}, Checkout`,
    );
    expect(now()).toMatchObject({ lockedReason: null, isAsking: false });
  });

  test("the question names the schedule, the policies that use it and the project", async () => {
    onSomeOnly();

    render(<Host scheduleId={SECONDARY} />);

    await waitFor(() => {
      expect(postMock).toHaveBeenCalledTimes(1);
    });

    const request: { url: unknown; data: JSONObject; headers: JSONObject } =
      postMock.mock.calls[0]![0] as {
        url: unknown;
        data: JSONObject;
        headers: JSONObject;
      };

    expect(String(request.url)).toMatch(
      /\/on-call-duty-policy-user-override\/add-access$/,
    );
    expect(request.data).toEqual({
      onCallDutyPolicyIds: [PAYMENTS, CHECKOUT],
      onCallDutyPolicyScheduleIds: [SECONDARY],
    });
    expect(request.headers["tenantid"]).toBe(PROJECT_ID);
    await settle();
  });

  test("allowed nowhere: locked, with the reason, and no longer asking", async () => {
    onSomeOnly();

    render(<Host scheduleId={SECONDARY} />);

    await waitFor(() => {
      expect(now()).toEqual({
        scopes: [],
        lockedReason: REASON,
        isAsking: false,
      });
    });
  });

  test.each([
    {
      what: "the server refuses the question",
      fail: (): void => {
        postMock.mockResolvedValue(new HTTPErrorResponse(500, {}, {}));
      },
    },
    {
      what: "the policies cannot be read",
      fail: (): void => {
        getListMock.mockRejectedValue(new Error("no answer"));
      },
    },
  ])(
    "$what: it stays locked, for nothing here guesses",
    async ({ fail }: { fail: () => void }) => {
      onSomeOnly();
      fail();

      render(<Host scheduleId={SECONDARY} />);

      await waitFor(() => {
        expect(now()).toEqual({
          scopes: [],
          lockedReason: REASON,
          isAsking: false,
        });
      });
    },
  );

  test("permissions that land after the page ask then: what was offered before is not kept", async () => {
    anywhere();

    const { rerender } = render(<Host scheduleId={SECONDARY} />);

    await waitFor(() => {
      expect(screen.getByTestId("offered")).toHaveTextContent("Checkout");
    });

    onSomeOnly();
    answerWith({
      global: false,
      onCallDutyPolicyIds: [PAYMENTS],
      onCallDutyPolicyScheduleIds: [],
    });
    rerender(<Host scheduleId={SECONDARY} />);

    // Never, for one moment, the wider answer of before.
    expect(now()).toMatchObject({ scopes: [], isAsking: true });

    await waitFor(() => {
      expect(screen.getByTestId("offered")).toHaveTextContent("Payments");
    });
    expect(screen.getByTestId("offered")).toHaveTextContent(/^Payments$/);
  });
});

describe("where nothing is asked", () => {
  test("somebody who may add no override at all is told why, and nothing is read", async () => {
    shortcutMock.mockReturnValue({ kind: "Locked", reason: "Ask an admin." });

    render(<Host scheduleId={SECONDARY} />);
    await settle();

    expect(now()).toEqual({
      scopes: [],
      lockedReason: "Ask an admin.",
      isAsking: false,
    });
    expect(getListMock).not.toHaveBeenCalled();
    expect(postMock).not.toHaveBeenCalled();
  });

  test("no schedule to ask about yet: nothing is offered and nothing is read", async () => {
    anywhere();

    render(<Host scheduleId={null} />);
    await settle();

    expect(now().scopes).toEqual([]);
    expect(getListMock).not.toHaveBeenCalled();
  });
});

import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import logger from "../../../../Server/Utils/Logger";
import {
  ON_CALL_POLICY_NOT_STARTED_FAULT,
  WORKSPACE_EXECUTE_ON_CALL_POLICY_FIELD,
  WorkspaceOnCallPoliciesExecution,
  getOnCallPoliciesNotStartedAnswer,
  getOnCallPoliciesStartedMarkdown,
  getOnCallPolicyNotStartedReason,
  isOnCallPolicyRefusal,
  logOnCallPolicyFaults,
  readPickedOnCallPolicyIds,
} from "../../../../Server/Utils/Workspace/WorkspaceExecuteOnCallPolicyForm";
import { WorkspaceAnswer } from "../../../../Server/Utils/Workspace/WorkspaceActionAnswers";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import PaymentRequiredException from "../../../../Types/Exception/PaymentRequiredException";
import ProductSwitchedOffException from "../../../../Types/Exception/ProductSwitchedOffException";
import ObjectID from "../../../../Types/ObjectID";
import ProductKey from "../../../../Types/Product/ProductKey";
import { ServerProductOffReason } from "../../../../Types/Product/ServerProductOffReason";

/*
 * THE CHATS' EXECUTE ON-CALL POLICY FORM, PICKING SEVERAL (#13651).
 *
 * Slack's modal and Microsoft Teams' card pick one on-call policy or
 * several, as the Dashboard's dialog does, and each picked is started on
 * its own. What the form hands back is read the same way whichever chat
 * sent it, and what is said when some were not started is worded once.
 */

const CHECKOUT: string = ObjectID.generate().toString();
const PAYMENTS: string = ObjectID.generate().toString();
const DATABASE: string = ObjectID.generate().toString();

function idsOf(ids: Array<ObjectID>): Array<string> {
  return ids.map((id: ObjectID): string => {
    return id.toString();
  });
}

describe("the policies picked in a chat's Execute On-Call Policy form", () => {
  test("are submitted under the field every chat's form has always used", () => {
    // A form opened before this change is still read when it is sent.
    expect(WORKSPACE_EXECUTE_ON_CALL_POLICY_FIELD).toBe("onCallPolicy");
  });

  test("Slack's multi-select hands them as a list, read in the order picked", () => {
    expect(
      idsOf(readPickedOnCallPolicyIds([PAYMENTS, CHECKOUT, DATABASE])),
    ).toEqual([PAYMENTS, CHECKOUT, DATABASE]);
  });

  test("Microsoft Teams' multi-select hands them as one string with commas between them", () => {
    expect(idsOf(readPickedOnCallPolicyIds(`${CHECKOUT},${PAYMENTS}`))).toEqual(
      [CHECKOUT, PAYMENTS],
    );
    // Spaces around a comma are no part of an id.
    expect(
      idsOf(readPickedOnCallPolicyIds(` ${CHECKOUT} , ${PAYMENTS} `)),
    ).toEqual([CHECKOUT, PAYMENTS]);
  });

  test("a form that picks one - Mattermost's, or one opened before the forms picked several - hands its one id", () => {
    expect(idsOf(readPickedOnCallPolicyIds(PAYMENTS))).toEqual([PAYMENTS]);
  });

  test("a policy picked twice is read once, where it was first picked", () => {
    expect(
      idsOf(readPickedOnCallPolicyIds([PAYMENTS, CHECKOUT, PAYMENTS])),
    ).toEqual([PAYMENTS, CHECKOUT]);
    expect(idsOf(readPickedOnCallPolicyIds(`${DATABASE},${DATABASE}`))).toEqual(
      [DATABASE],
    );
  });

  test("what is not an id is left out", () => {
    expect(
      idsOf(
        readPickedOnCallPolicyIds([
          "",
          "not-an-id",
          42,
          null,
          { value: PAYMENTS },
          CHECKOUT,
        ]),
      ),
    ).toEqual([CHECKOUT]);
    expect(
      idsOf(readPickedOnCallPolicyIds(`,,${PAYMENTS},drop table,`)),
    ).toEqual([PAYMENTS]);
  });

  test.each([undefined, null, "", 42, {}, true])(
    "nothing picked (%p) is no policy at all",
    (value: unknown) => {
      expect(readPickedOnCallPolicyIds(value)).toEqual([]);
    },
  );
});

describe("why a policy was not started, as the person is told it", () => {
  test.each([
    [
      "a permission",
      new NotAuthorizedException(
        "You do not have permission to execute an on-call policy for this alert.",
      ),
    ],
    [
      "a value or a record's state",
      new BadDataException(
        "This alert is resolved, so no on-call policy can be started for it.",
      ),
    ],
    [
      "the project's plan",
      new PaymentRequiredException("This feature needs the Growth plan."),
    ],
    [
      "a product switched off",
      new ProductSwitchedOffException({
        product: ProductKey.OnCall,
        reason: ServerProductOffReason.SwitchedOff,
      }),
    ],
  ])(
    "a refusal for %s is said in its own words",
    (_label: string, refusal: Error) => {
      expect(isOnCallPolicyRefusal(refusal)).toBe(true);
      expect(getOnCallPolicyNotStartedReason(refusal)).toBe(refusal.message);
    },
  );

  test("anything else is OneUptime's to log, and the person is told to try again, never the error", () => {
    const fault: Error = new Error(
      "duplicate key value violates unique constraint on table OnCallDutyPolicyExecutionLog",
    );

    expect(isOnCallPolicyRefusal(fault)).toBe(false);
    expect(getOnCallPolicyNotStartedReason(fault)).toBe(
      ON_CALL_POLICY_NOT_STARTED_FAULT,
    );
    expect(getOnCallPolicyNotStartedReason("timeout")).toBe(
      ON_CALL_POLICY_NOT_STARTED_FAULT,
    );
    // A refusal that says nothing is no reason either.
    expect(getOnCallPolicyNotStartedReason(new BadDataException(""))).toBe(
      ON_CALL_POLICY_NOT_STARTED_FAULT,
    );
    expect(ON_CALL_POLICY_NOT_STARTED_FAULT).toBe(
      "OneUptime could not start it. Try again in a few minutes.",
    );
  });
});

describe("what a chat says once the policies picked were started", () => {
  test("every one started: as the Dashboard's dialog says it", () => {
    expect(getOnCallPoliciesStartedMarkdown(1).toString()).toBe(
      "On-call policy started.",
    );
    // The count is the only value: the words are as the Dashboard says them.
    expect(getOnCallPoliciesStartedMarkdown(3).toString()).toBe(
      "3 on-call policies started.",
    );
  });

  const RESOLVED: BadDataException = new BadDataException(
    "This alert is resolved, so no on-call policy can be started for it.",
  );
  const NO_PERMISSION: NotAuthorizedException = new NotAuthorizedException(
    "You do not have permission to execute an on-call policy for this alert.",
  );

  test("one not started beside two that were: it is named, with why, and the others are counted", () => {
    const execution: WorkspaceOnCallPoliciesExecution = {
      started: [new ObjectID(CHECKOUT), new ObjectID(DATABASE)],
      notStarted: [
        {
          policyId: new ObjectID(PAYMENTS),
          name: "Payments on-call",
          error: RESOLVED,
        },
      ],
    };

    expect(getOnCallPoliciesNotStartedAnswer(execution)).toEqual({
      markdown: [
        "1 on-call policy was not started:",
        "",
        "- **Payments on-call**: This alert is resolved, so no on-call policy can be started for it.",
        "",
        "The other 2 on-call policies were started.",
      ].join("\n"),
      text: "1 on-call policy was not started: Payments on-call. The other 2 on-call policies were started.",
    });
  });

  test("one not started beside one that was", () => {
    const answer: WorkspaceAnswer = getOnCallPoliciesNotStartedAnswer({
      started: [new ObjectID(CHECKOUT)],
      notStarted: [
        {
          policyId: new ObjectID(PAYMENTS),
          name: "Payments on-call",
          error: NO_PERMISSION,
        },
      ],
    });

    expect(answer.markdown).toMatch(
      /\n\nThe other on-call policy was started\.$/,
    );
    expect(answer.text).toBe(
      "1 on-call policy was not started: Payments on-call. The other on-call policy was started.",
    );
  });

  test("none started: each is named, with why, and nothing says any other was", () => {
    const answer: WorkspaceAnswer = getOnCallPoliciesNotStartedAnswer({
      started: [],
      notStarted: [
        {
          policyId: new ObjectID(CHECKOUT),
          name: "Checkout on-call",
          error: NO_PERMISSION,
        },
        {
          policyId: new ObjectID(PAYMENTS),
          name: "Payments on-call",
          error: new Error("socket hang up"),
        },
      ],
    });

    expect(answer).toEqual({
      markdown: [
        "2 on-call policies were not started:",
        "",
        "- **Checkout on-call**: You do not have permission to execute an on-call policy for this alert.",
        `- **Payments on-call**: ${ON_CALL_POLICY_NOT_STARTED_FAULT}`,
      ].join("\n"),
      text: "2 on-call policies were not started: Checkout on-call, Payments on-call.",
    });
    // Never the error a person cannot act on.
    expect(answer.markdown).not.toContain("socket hang up");
  });

  test("a policy whose name the person cannot read is told by why alone", () => {
    expect(
      getOnCallPoliciesNotStartedAnswer({
        started: [new ObjectID(CHECKOUT)],
        notStarted: [
          { policyId: new ObjectID(PAYMENTS), name: null, error: RESOLVED },
        ],
      }),
    ).toEqual({
      markdown: [
        "1 on-call policy was not started:",
        "",
        "- This alert is resolved, so no on-call policy can be started for it.",
        "",
        "The other on-call policy was started.",
      ].join("\n"),
      text: "1 on-call policy was not started. The other on-call policy was started.",
    });
  });

  test("a name and a reason are placed as text: Markdown in a policy's name is shown as typed", () => {
    const answer: WorkspaceAnswer = getOnCallPoliciesNotStartedAnswer({
      started: [],
      notStarted: [
        {
          policyId: new ObjectID(PAYMENTS),
          name: "*Payments* [open](https://example.com) <@channel>",
          error: new BadDataException("Policy _db_ refused."),
        },
      ],
    });

    // Neither bold, nor a link, nor a mention: each escaped as typed.
    expect(answer.markdown).toContain("\\*Payments\\*");
    expect(answer.markdown).toContain("\\[open\\]");
    expect(answer.markdown).not.toContain("<@channel>");
    expect(answer.markdown).toContain("\\_db\\_");
    // The plain text is the name as typed.
    expect(answer.text).toBe(
      "1 on-call policy was not started: *Payments* [open](https://example.com) <@channel>.",
    );
  });
});

describe("what kept a policy from starting, logged for an operator", () => {
  afterEach((): void => {
    jest.restoreAllMocks();
  });

  test("only what is not a refusal, with the policy and the chat it was picked in", () => {
    const errorLog: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});
    const fault: Error = new Error("Connection terminated unexpectedly");

    logOnCallPolicyFaults({
      chat: "Microsoft Teams",
      execution: {
        started: [new ObjectID(CHECKOUT)],
        notStarted: [
          {
            policyId: new ObjectID(PAYMENTS),
            name: "Payments on-call",
            error: new BadDataException("This alert is resolved."),
          },
          {
            policyId: new ObjectID(DATABASE),
            name: "Database on-call",
            error: fault,
          },
        ],
      },
    });

    expect(errorLog.mock.calls).toEqual([
      [`Could not start on-call policy ${DATABASE} picked in Microsoft Teams`],
      [fault],
    ]);
  });
});

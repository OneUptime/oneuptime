import { EpisodeCreatedStep } from "../../../../Server/Utils/Episode/EpisodeCreatedFollowUp";
import { OnCallRulesPaging } from "../../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../../Server/Utils/OnCall/OnCallRulePagingHold";
import PagingLeftToJob, {
  PAGING_STEP,
} from "../../../../Server/Utils/RecordCreatedFollowUp/PagingLeftToJob";
import { JSONObject } from "../../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * What a new record's on-call rules paged where it was made, carried to its
 * follow-up job with its paging step when that step failed there (#13595):
 * the job pages with it - each hold kept - rather than with on-call rules
 * read again, which would find the policies they added on the record
 * already, and page those right away.
 */

const PRIMARY: string = "13595000-5a7e-4ddd-8eee-0000000000c1";
const DATABASE: string = "13595000-5a7e-4ddd-8eee-0000000000c2";
const OBSERVERS: string = "13595000-5a7e-4ddd-8eee-0000000000c3";

const WORKING_HOURS: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-11T09:00:00.000Z"),
  waitingStatusMessage:
    "Waiting for working hours. Paging starts Fri 09:00 (Europe/London).",
};

const AI: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-10T10:05:00.000Z"),
  waitingStatusMessage: "OneUptime AI is looking into it first.",
  isAiHold: true,
};

function paging(): OnCallRulesPaging {
  return {
    addedPolicyIds: [PRIMARY, DATABASE],
    observerPolicyIds: [OBSERVERS],
    holds: new Map<string, OnCallRulePagingHold>([
      [DATABASE, WORKING_HOURS],
      [OBSERVERS, AI],
    ]),
  };
}

// What Valkey hands back of what a job was told: its JSON.
function asKeptByValkey(value: JSONObject): JSONObject {
  return JSON.parse(JSON.stringify(value)) as JSONObject;
}

describe("PagingLeftToJob", () => {
  test("what the rules paged comes back as it went: the policies they added, those they page as observers, and each hold", () => {
    expect(
      PagingLeftToJob.fromJSON(
        asKeptByValkey(PagingLeftToJob.toJSON(paging())),
      ),
    ).toEqual(paging());
  });

  test("is kept as plain JSON: a hold's moment as its ISO time", () => {
    expect(PagingLeftToJob.toJSON(paging())).toEqual({
      addedPolicyIds: [PRIMARY, DATABASE],
      observerPolicyIds: [OBSERVERS],
      holds: {
        [DATABASE]: {
          pagingStartsAt: "2026-12-11T09:00:00.000Z",
          waitingStatusMessage: WORKING_HOURS.waitingStatusMessage,
        },
        [OBSERVERS]: {
          pagingStartsAt: "2026-12-10T10:05:00.000Z",
          waitingStatusMessage: AI.waitingStatusMessage,
          isAiHold: true,
        },
      },
    });
  });

  test("rules that page nothing more come back paging nothing more", () => {
    expect(
      PagingLeftToJob.fromJSON(
        asKeptByValkey(
          PagingLeftToJob.toJSON({
            addedPolicyIds: [],
            observerPolicyIds: [],
            holds: new Map<string, OnCallRulePagingHold>(),
          }),
        ),
      ),
    ).toEqual({
      addedPolicyIds: [],
      observerPolicyIds: [],
      holds: new Map<string, OnCallRulePagingHold>(),
    });
  });

  test("a hold without a moment is not kept: it holds nothing", () => {
    const json: JSONObject = PagingLeftToJob.toJSON({
      addedPolicyIds: [DATABASE],
      observerPolicyIds: [],
      holds: new Map<string, OnCallRulePagingHold>([
        [
          DATABASE,
          {
            pagingStartsAt: new Date("not a time"),
            waitingStatusMessage: "Waiting.",
          },
        ],
      ]),
    });

    expect(json["holds"]).toEqual({});
  });

  test("what cannot be read is left out: a list that is not one is empty, a hold without a moment or a message is dropped", () => {
    expect(
      PagingLeftToJob.fromJSON({
        addedPolicyIds: "a policy",
        observerPolicyIds: [OBSERVERS, "", 7] as unknown as Array<string>,
        holds: {
          [PRIMARY]: { waitingStatusMessage: "Waiting." },
          [DATABASE]: {
            pagingStartsAt: "not a time",
            waitingStatusMessage: "Waiting.",
          },
          [OBSERVERS]: { pagingStartsAt: "2026-12-11T09:00:00.000Z" },
          another: "a hold",
        },
      }),
    ).toEqual({
      addedPolicyIds: [],
      observerPolicyIds: [OBSERVERS],
      holds: new Map<string, OnCallRulePagingHold>(),
    });

    expect(PagingLeftToJob.fromJSON({})).toEqual({
      addedPolicyIds: [],
      observerPolicyIds: [],
      holds: new Map<string, OnCallRulePagingHold>(),
    });
  });

  test("the step it is carried with has one name, for an incident's, an alert's and an episode's paging step alike", () => {
    expect(PAGING_STEP).toBe("paging");
    expect(EpisodeCreatedStep.Paging).toBe(PAGING_STEP);
  });

  test("marks a paging step left before its on-call rules ran, and keeps normal left paging unmarked (#13653)", () => {
    const beforeRules: JSONObject = asKeptByValkey(
      PagingLeftToJob.withOnCallRulesToRun(),
    ) as JSONObject;

    expect(PagingLeftToJob.needsOnCallRules(beforeRules)).toBe(true);
    expect(
      PagingLeftToJob.needsOnCallRules(
        asKeptByValkey(PagingLeftToJob.toJSON(paging())) as JSONObject,
      ),
    ).toBe(false);
    expect(PagingLeftToJob.needsOnCallRules({})).toBe(false);
    expect(PagingLeftToJob.fromJSON(beforeRules)).toEqual({
      addedPolicyIds: [],
      observerPolicyIds: [],
      holds: new Map<string, OnCallRulePagingHold>(),
    });
  });
});

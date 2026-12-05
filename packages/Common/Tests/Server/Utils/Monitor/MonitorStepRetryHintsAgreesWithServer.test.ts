import APIRequestCriteria from "../../../../Server/Utils/Monitor/Criteria/APIRequestCriteria";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../../../Types/Monitor/CriteriaFilter";
import ProbeMonitorResponse from "../../../../Types/Probe/ProbeMonitorResponse";
import ObjectID from "../../../../Types/ObjectID";
import MonitorStepRetryHints, {
  StatusFilterJudgement,
} from "../../../../Utils/Monitor/MonitorStepRetryHints";
import { describe, expect, test } from "@jest/globals";

/*
 * THE RETRY HINTS READ A FILTER AS THE SERVER JUDGES IT (#12305).
 *
 * A probe no longer tries again an answer whose status the step's criteria
 * take as healthy, as the server worked it out before it took the criteria
 * out (MonitorStepRetryHints). That reading must never say a filter is met,
 * or not met, where the server's own judgement of a probe's answer
 * (APIRequestCriteria) would say otherwise - or a status would be taken as
 * healthy that opens an incident. So for every filter type, a spread of
 * thresholds as people write them, and statuses from 200 to 599, each
 * judgement the hints make is held to the server's: met where it is met,
 * not met where it is not. What they cannot decide from the status alone
 * they say is not known, and that is held to nothing.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

// A probe's answer with this status: online, not timed out, as a probe reports every answer.
function answerWith(statusCode: number): ProbeMonitorResponse {
  return {
    projectId: PROJECT_ID,
    monitorId: MONITOR_ID,
    monitorStepId: ObjectID.generate(),
    probeId: ObjectID.generate(),
    failureCause: "",
    monitoredAt: new Date("2026-12-03T12:00:00.000Z"),
    isOnline: true,
    isTimeout: false,
    responseCode: statusCode,
    responseTimeInMs: 120,
  };
}

const THRESHOLDS: Array<string | number | undefined> = [
  undefined,
  "",
  "abc",
  "401",
  " 404 ",
  "4xx",
  "0x191",
  "401.9",
  0,
  200,
  399,
  400,
  401,
  404,
  499,
  500,
  503,
  599,
  600,
  401.5,
];

const STATUS_CODES: Array<number> = [
  200, 204, 301, 399, 400, 401, 403, 404, 405, 429, 499, 500, 501, 503, 599,
];

describe("MonitorStepRetryHints.judgeFilter agrees with the server's judgement of a probe's answer", () => {
  test.each([
    CheckOn.ResponseStatusCode,
    CheckOn.IsOnline,
    CheckOn.IsRequestTimeout,
  ])(
    "%s: wherever it says met or not met, so does APIRequestCriteria",
    async (checkOn: CheckOn) => {
      const disagreements: Array<string> = [];
      let decided: number = 0;

      for (const filterType of Object.values(FilterType)) {
        for (const threshold of THRESHOLDS) {
          const filter: CriteriaFilter = {
            checkOn: checkOn,
            filterType: filterType,
            value: threshold,
          };

          for (const statusCode of STATUS_CODES) {
            const judgement: StatusFilterJudgement =
              MonitorStepRetryHints.judgeFilter(filter, statusCode);

            if (judgement === StatusFilterJudgement.NotKnown) {
              continue;
            }

            decided++;

            const isMetByServer: boolean = Boolean(
              await APIRequestCriteria.isMonitorInstanceCriteriaFilterMet({
                dataToProcess: answerWith(statusCode),
                criteriaFilter: filter,
                stepScope: undefined,
              }),
            );

            if (isMetByServer !== (judgement === StatusFilterJudgement.Met)) {
              disagreements.push(
                `${checkOn} ${filterType} ${JSON.stringify(threshold)} answered ${statusCode}: hints say ${judgement}, the server says ${isMetByServer ? "met" : "not met"}`,
              );
            }
          }
        }
      }

      expect(disagreements).toEqual([]);
      // It decides most of what it is asked: it is not agreeing by saying "not known" to everything.
      expect(decided).toBeGreaterThan(
        checkOn === CheckOn.ResponseStatusCode ? 1000 : 50,
      );
    },
  );
});

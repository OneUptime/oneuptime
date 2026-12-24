import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import { JSONObject } from "../../../../Types/JSON";
import JSONFunctions from "../../../../Types/JSONFunctions";
import { MonitorRecommendationCoverageQuestion } from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCoverageQuestions";
import fs from "fs";
import path from "path";
import zlib from "zlib";

/*
 * THE RECOMMENDED MONITORS THAT RUST'S SERVER IS TESTED WITH.
 *
 * RustRecommendationCoverageGuard.test.ts writes them, and says what for.
 */

const FIXTURE: string = path.resolve(
  __dirname,
  "../../../../../../rust/crates/ou-domain-core/tests/fixtures/recommended_monitors.json.gz",
);

// Every step, criteria, incident and alert gets an id of its own when it is made.
const MADE_ID: string = "20000000-0000-4000-8000-000000000000";

export interface RecommendedMonitor
  extends MonitorRecommendationCoverageQuestion {
  // As the Dashboard sends them, every id that was made for them the same.
  monitorSteps: JSONObject;
  // The steps of the monitors that earlier versions made from it.
  earlierSteps: Array<JSONObject>;
}

export interface OtherStep {
  what: string;
  step: JSONObject;
  fingerprint: string | null;
}

export interface RecommendedMonitors {
  recommended: Array<RecommendedMonitor>;
  others: Array<OtherStep>;
}

// A value as it is sent and stored.
export function asSent(value: JSONObject): JSONObject {
  return JSON.parse(
    JSON.stringify(value, (key: string, held: unknown): unknown => {
      return key === "id" && typeof held === "string" ? MADE_ID : held;
    }),
  ) as JSONObject;
}

export function stepsAsSent(monitor: Monitor): JSONObject {
  return asSent(
    JSONFunctions.serialize(BaseModel.toJSON(monitor, Monitor))[
      "monitorSteps"
    ] as JSONObject,
  );
}

export function readRecommendedMonitors(): RecommendedMonitors {
  return JSON.parse(
    zlib.gunzipSync(fs.readFileSync(FIXTURE)).toString("utf8"),
  ) as RecommendedMonitors;
}

export function writeRecommendedMonitors(monitors: RecommendedMonitors): void {
  fs.writeFileSync(
    FIXTURE,
    zlib.gzipSync(JSON.stringify(monitors), { level: 9 }),
  );
}

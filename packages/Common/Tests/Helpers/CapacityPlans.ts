import fs from "fs";
import path from "path";
import { JSONObject } from "../../Types/JSON";

/*
 * THE CAPACITY PLANS THE SERVER ANSWERS (#13095), each by the server it is of,
 * and the scale profiles it reads them by. The server alone works a plan out:
 * its tests (rust/crates/ou-admin/src/capacity_plan/tests.rs) compare this
 * file with what it answers, and the page's read it here.
 */
const FROM_THE_SERVER: {
  plans: Record<string, JSONObject>;
  profiles: Array<{ name: string; telemetryUpToGbPerDay: number }>;
} = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../..",
      "rust/crates/ou-admin/tests/fixtures/capacity_plans.json",
    ),
    "utf8",
  ),
) as {
  plans: Record<string, JSONObject>;
  profiles: Array<{ name: string; telemetryUpToGbPerDay: number }>;
};

export const CAPACITY_PLAN_SERVERS: ReadonlyArray<string> = Object.keys(
  FROM_THE_SERVER.plans,
);

export const SERVER_SCALE_PROFILES: ReadonlyArray<{
  name: string;
  telemetryUpToGbPerDay: number;
}> = FROM_THE_SERVER.profiles;

// What the server answers of one of them, as a page is handed it: a copy of its own.
export function getCapacityPlanOf(server: string): JSONObject {
  const plan: JSONObject | undefined = FROM_THE_SERVER.plans[server];

  if (!plan) {
    throw new Error(`capacity_plans.json has no plan of a server "${server}".`);
  }

  return JSON.parse(JSON.stringify(plan)) as JSONObject;
}

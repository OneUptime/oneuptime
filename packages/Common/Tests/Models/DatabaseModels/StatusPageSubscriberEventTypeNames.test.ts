import StatusPageSubscriber from "../../../Models/DatabaseModels/StatusPageSubscriber";
import StatusPageEventType from "../../../Types/StatusPage/StatusPageEventType";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE API REFERENCE NAMES THE EVENTS A SUBSCRIBER CAN CHOOSE.
 *
 * The server asks by these names whom an event reaches, and refuses any
 * other word, such as "Incidents", so the description gives every name as
 * it has to be sent (#20577).
 */

const NAMES: Array<string> = Object.values(StatusPageEventType).sort();

const SERVER: string = path.join(
  __dirname,
  "../../../../../rust/crates/ou-model-hooks/src/resource_defaults/status_page_event_types.rs",
);

describe("the names of a status page subscriber's event types", () => {
  test("are the ones its description gives", () => {
    const description: string =
      new StatusPageSubscriber().getTableColumnMetadata("statusPageEventTypes")
        .description || "";
    const named: Array<string> = (description.match(/"[^"]+"/g) || []).map(
      (name: string): string => {
        return name.slice(1, -1);
      },
    );

    expect(named.sort()).toEqual(NAMES);
  });

  test("are the ones the server takes and asks by", () => {
    const known: Array<string> = Array.from(
      fs.readFileSync(SERVER, "utf8").matchAll(/Self::\w+ => "([^"]+)"/g),
      (found: RegExpMatchArray): string => {
        return found[1] || "";
      },
    );

    expect(known.sort()).toEqual(NAMES);
  });
});

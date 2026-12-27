import StatusPageSubscriberNotificationTemplate from "../../../Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationMethod from "../../../Types/StatusPage/StatusPageSubscriberNotificationMethod";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import zlib from "zlib";

/*
 * THE API REFERENCE SAYS WHICH SUBSCRIBER TEMPLATES ARE NOT USED (#20557).
 *
 * The API takes a template for webhooks, and for an event that only emails
 * use one for, as it always has, so no saved configuration breaks. The
 * reference said that it customizes what they are sent.
 *
 * The API reference and the Terraform documentation are made from the schema
 * IR, which says the same.
 */

const template: StatusPageSubscriberNotificationTemplate =
  new StatusPageSubscriberNotificationTemplate();

const WEBHOOKS: string =
  "A Webhook template is kept and not used: webhook subscribers always get the standard JSON payload.";

function columnDescription(column: string): string {
  return template.getTableColumnMetadata(column).description || "";
}

describe("the descriptions of a subscriber notification template", () => {
  test("no webhook is said to be customized by one", () => {
    expect(template.tableDescription).toContain(WEBHOOKS);
    expect(columnDescription("notificationMethod")).toContain(WEBHOOKS);

    // Every method the API takes is still named.
    for (const method of Object.values(
      StatusPageSubscriberNotificationMethod,
    )) {
      expect(columnDescription("notificationMethod")).toContain(method);
    }
  });

  test("the events that only an Email template is used for are named", () => {
    expect(columnDescription("eventType")).toContain(
      "For Subscriber Subscription Confirmation, Subscriber Subscribed and Subscriber Report only an Email template is used",
    );
  });

  test("the schema IR says the same", () => {
    const schema: {
      postgresModels: Array<{
        tableName: string;
        tableDescription: string;
        columns: Array<{ name: string; description: string }>;
      }>;
    } = JSON.parse(
      zlib
        .gunzipSync(
          fs.readFileSync(
            path.join(
              __dirname,
              "../../../../../rust/schema-ir/schema-ir.json.gz",
            ),
          ),
        )
        .toString("utf8"),
    );
    const model: (typeof schema.postgresModels)[number] =
      schema.postgresModels.find(
        (candidate: (typeof schema.postgresModels)[number]): boolean => {
          return (
            candidate.tableName === "StatusPageSubscriberNotificationTemplate"
          );
        },
      )!;

    expect(model.tableDescription).toBe(template.tableDescription);

    for (const name of ["eventType", "notificationMethod"]) {
      expect(
        model.columns.find((column: { name: string }): boolean => {
          return column.name === name;
        })!.description,
      ).toBe(columnDescription(name));
    }
  });
});

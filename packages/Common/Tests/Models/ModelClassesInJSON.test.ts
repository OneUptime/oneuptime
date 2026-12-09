import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import CommonModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/CommonModel";
import Log from "../../Models/AnalyticsModels/Log";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../Models/DatabaseModels/Incident";
import Monitor from "../../Models/DatabaseModels/Monitor";
import { JSONObject } from "../../Types/JSON";
import { describe, expect, it } from "@jest/globals";

/*
 * JSON.stringify calls a value's toJSON with the value's key, and every model
 * class inherits its base's static toJSON(model, modelType). So a value that
 * holds a model class (a table's modelType, a form's props) called it with a
 * key and no model type, and it threw: "modelType is not a constructor" for a
 * database model, "model.toJSON is not a function" for an analytics one.
 * Jest's workers send a failed assertion's values to the parent as JSON, so
 * a failed assertion over such a value reported "Test suite failed to run"
 * instead of its diff (#13483). A model class now turns into its name, and a
 * real call, with a model and its type, is unchanged.
 */

// The error a failed assertion throws, which a Jest worker sends to the parent.
const failedAssertionOf: (assertion: () => void) => Error = (
  assertion: () => void,
): Error => {
  try {
    assertion();
  } catch (error) {
    return error as Error;
  }

  throw new Error("The assertion passed, so nothing would be sent");
};

describe("A model class in JSON.stringify", () => {
  it("turns a database model class into its name", () => {
    expect(JSON.stringify({ modelType: Incident })).toBe(
      '{"modelType":"Incident"}',
    );
  });

  it("turns an analytics model class into its name", () => {
    expect(JSON.stringify({ modelType: Log })).toBe('{"modelType":"Log"}');
  });

  it("turns the base classes themselves into their names", () => {
    expect(JSON.stringify([BaseModel, AnalyticsBaseModel, CommonModel])).toBe(
      '["DatabaseBaseModel","AnalyticsBaseModel","CommonModel"]',
    );
  });

  it("turns a model class into its name wherever it is: alone, in a list, deep in an object", () => {
    expect(JSON.stringify(Incident)).toBe('"Incident"');
    expect(
      JSON.stringify({
        tables: [{ modelType: Monitor }, { modelType: Log }],
        title: "Monitors and logs",
      }),
    ).toBe(
      '{"tables":[{"modelType":"Monitor"},{"modelType":"Log"}],"title":"Monitors and logs"}',
    );
  });

  it("lets a failed assertion over model classes reach Jest's parent process with its values", () => {
    const failure: Error = failedAssertionOf(() => {
      expect({ modelType: Incident, title: "Database is down" }).toEqual({
        modelType: Log,
        title: "Database is up",
      });
    });

    const sent: JSONObject = JSON.parse(JSON.stringify(failure)) as JSONObject;

    expect(sent["matcherResult"]).toMatchObject({
      actual: { modelType: "Incident", title: "Database is down" },
      expected: { modelType: "Log", title: "Database is up" },
      pass: false,
    });
  });
});

describe("A model's static toJSON, called with a model and its type", () => {
  it("still turns a database model into its JSON", () => {
    const incident: Incident = new Incident();
    incident._id = "incident-id";
    incident.title = "Database is down";

    const json: JSONObject = BaseModel.toJSON(incident, Incident);

    expect(json["_id"]).toBe("incident-id");
    expect(json["title"]).toBe("Database is down");
    expect("description" in json).toBe(false);
  });

  it("still turns an analytics model into its JSON", () => {
    const log: Log = new Log();
    log.setColumnValue("severityText", "Error");

    const json: JSONObject = AnalyticsBaseModel.toJSON(log, Log);

    expect(json).toEqual(log.toJSON());
    expect(json["severityText"]).toBe("Error");
  });
});

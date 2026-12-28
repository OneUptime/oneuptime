import DatabaseProperty from "../Database/DatabaseProperty";
import BadDataException from "../Exception/BadDataException";
import { JSONArray, JSONObject, ObjectType } from "../JSON";
import JSONFunctions from "../JSONFunctions";
import { joinSerializableObjectDictionary } from "../JoinedSerializableObjects";
import ObjectID from "../ObjectID";
import { Translator } from "../Translator";
import MonitorStep, { MonitorStepValidationOptions } from "./MonitorStep";
import MonitorStepLimit from "./MonitorStepLimit";
import MonitorType from "./MonitorType";

export interface MonitorStepsType {
  monitorStepsInstanceArray: Array<MonitorStep>;
  defaultMonitorStatusId?: ObjectID | undefined;
}

export default class MonitorSteps extends DatabaseProperty {
  public data: MonitorStepsType | undefined = undefined;

  public constructor() {
    super();
    this.data = {
      monitorStepsInstanceArray: [new MonitorStep()],
      defaultMonitorStatusId: undefined,
    };
  }

  public static getNewMonitorStepsAsJSON(): JSONObject {
    return {
      _type: ObjectType.MonitorSteps,
      value: {
        monitorStepsInstanceArray: [new MonitorStep().toJSON()],
        defaultMonitorStatusId: undefined,
      },
    };
  }

  public static getDefaultMonitorSteps(arg: {
    defaultMonitorStatusId: ObjectID;
    monitorType: MonitorType;
    monitorName: string;
    onlineMonitorStatusId: ObjectID;
    offlineMonitorStatusId: ObjectID;
    defaultIncidentSeverityId: ObjectID;
    defaultAlertSeverityId: ObjectID;
    // See MonitorCriteria.getDefaultMonitorCriteria.
    warningAlertSeverityId?: ObjectID | undefined;
    // The reader's: see MonitorCriteria.getDefaultMonitorCriteria.
    translator?: Translator | undefined;
  }): MonitorSteps {
    const monitorSteps: MonitorSteps = new MonitorSteps();

    monitorSteps.data = {
      monitorStepsInstanceArray: [MonitorStep.getDefaultMonitorStep(arg)],
      defaultMonitorStatusId: arg.defaultMonitorStatusId,
    };

    return monitorSteps;
  }

  public setMonitorStepsInstanceArray(monitorSteps: Array<MonitorStep>): void {
    if (this.data) {
      this.data.monitorStepsInstanceArray = monitorSteps;
    }
  }

  public static clone(monitorSteps: MonitorSteps): MonitorSteps {
    return MonitorSteps.fromJSON(monitorSteps.toJSON());
  }

  public setDefaultMonitorStatusId(
    monitorStatusId: ObjectID | undefined,
  ): MonitorSteps {
    if (this.data) {
      this.data.defaultMonitorStatusId = monitorStatusId;
    }

    return this;
  }

  public override toJSON(): JSONObject {
    if (!this.data) {
      return MonitorSteps.getNewMonitorStepsAsJSON();
    }

    return JSONFunctions.serialize({
      _type: ObjectType.MonitorSteps,
      value: {
        monitorStepsInstanceArray: this.data.monitorStepsInstanceArray.map(
          (step: MonitorStep) => {
            return step.toJSON();
          },
        ),
        defaultMonitorStatusId:
          this.data.defaultMonitorStatusId?.toString() || undefined,
      },
    });
  }

  public static override fromJSON(
    json: JSONObject | MonitorSteps | null | undefined,
  ): MonitorSteps {
    if (!json) {
      return new MonitorSteps();
    }

    if (json instanceof MonitorSteps) {
      return json;
    }

    if (json["_type"] !== "MonitorSteps") {
      throw new BadDataException("Invalid monitor steps");
    }

    if (!json["value"]) {
      throw new BadDataException("Invalid monitor steps");
    }

    if (!(json["value"] as JSONObject)["monitorStepsInstanceArray"]) {
      throw new BadDataException("Invalid monitor steps");
    }

    const monitorStepsInstanceArray: JSONArray = (json["value"] as JSONObject)[
      "monitorStepsInstanceArray"
    ] as JSONArray;

    const monitorSteps: MonitorSteps = new MonitorSteps();

    monitorSteps.data = {
      monitorStepsInstanceArray: monitorStepsInstanceArray.map(
        (json: JSONObject) => {
          return MonitorStep.fromJSON(json);
        },
      ),
      defaultMonitorStatusId: (json["value"] as JSONObject)[
        "defaultMonitorStatusId"
      ]
        ? new ObjectID(
            (json["value"] as JSONObject)["defaultMonitorStatusId"] as string,
          )
        : undefined,
    };

    return monitorSteps;
  }

  public static getValidationError(
    value: MonitorSteps | null | undefined,
    monitorType: MonitorType,
    options?: MonitorStepValidationOptions,
  ): string | null {
    if (!value || !value.data) {
      return "Monitor Steps is required";
    }

    if (
      !value.data.monitorStepsInstanceArray ||
      value.data.monitorStepsInstanceArray.length === 0
    ) {
      return "Monitor Steps is required";
    }

    const tooManySteps: string | null = MonitorStepLimit.getLimitError(value);

    if (tooManySteps) {
      return tooManySteps;
    }

    if (!value.data.defaultMonitorStatusId) {
      return "Default Monitor Status is required";
    }

    for (const step of value.data.monitorStepsInstanceArray) {
      const stepError: string | null = MonitorStep.getValidationError(
        step,
        monitorType,
        options,
      );

      if (stepError) {
        return stepError;
      }
    }

    return null;
  }

  public static override toDatabase(value: MonitorSteps): JSONObject | null {
    if (value && value instanceof MonitorSteps) {
      return MonitorSteps.toDatabaseJSON((value as MonitorSteps).toJSON());
    } else if (value) {
      return JSONFunctions.serialize(value as any);
    }

    return null;
  }

  /*
   * Steps as they are written to the database: each step without what only
   * travels to a probe (MonitorStep.toDatabaseJSON) - a monitor's own
   * record never holds the seed of a one-time code secret.
   */
  public static toDatabaseJSON(json: JSONObject): JSONObject {
    const value: JSONObject | undefined = json["value"] as
      | JSONObject
      | undefined;
    const steps: unknown = value?.["monitorStepsInstanceArray"];

    if (!value || !Array.isArray(steps)) {
      return json;
    }

    return {
      ...json,
      value: {
        ...value,
        monitorStepsInstanceArray: (steps as JSONArray).map(
          (step: unknown): JSONObject => {
            return MonitorStep.toDatabaseJSON(step as JSONObject);
          },
        ),
      },
    };
  }

  public static override fromDatabase(value: JSONObject): MonitorSteps | null {
    if (!value) {
      return null;
    }

    /*
     * Be lenient when reading from the database. Some rows can be created
     * with malformed monitorSteps (e.g. via Terraform or older migrations),
     * and throwing here makes those rows un-deletable and un-readable —
     * `_deleteBy` selects every column for the audit-log snapshot, so a
     * single bad row blocks DELETE entirely. Strict validation still runs
     * via fromJSON / getValidationError on writes from the API layer, which
     * is the right place to reject bad input.
     */
    try {
      return MonitorSteps.fromJSON(value);
    } catch {
      return new MonitorSteps();
    }
  }

  public override toString(): string {
    return JSON.stringify(this.toJSON());
  }
}

/*
 * JSON naming a monitor's steps reads back as one wherever this module is loaded: it
 * joins SerializableObjectDictionary here rather than being imported by it,
 * so a page that never reads a monitor does not download every monitor type
 * (JoinedSerializableObjects).
 */
joinSerializableObjectDictionary(ObjectType.MonitorSteps, MonitorSteps);

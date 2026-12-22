import DatabaseProperty from "../Database/DatabaseProperty";
import BadDataException from "../Exception/BadDataException";
import { JSONArray, JSONObject, ObjectType } from "../JSON";
import JSONFunctions from "../JSONFunctions";
import { joinSerializableObjectDictionary } from "../JoinedSerializableObjects";
import ObjectID from "../ObjectID";
import { Translator } from "../Translator";
import MonitorCriteriaInstance from "./MonitorCriteriaInstance";
import MonitorType from "./MonitorType";

export interface MonitorCriteriaType {
  monitorCriteriaInstanceArray: Array<MonitorCriteriaInstance>;
}

export default class MonitorCriteria extends DatabaseProperty {
  public data: MonitorCriteriaType | undefined = undefined;

  public constructor() {
    super();
    this.data = {
      monitorCriteriaInstanceArray: [new MonitorCriteriaInstance()],
    };
  }

  /*
   * The criteria a new monitor of this type starts with, in the order they
   * are evaluated: offline, then the "expires soon" warning for the types
   * that have one, then online. Only the first criteria that matches is
   * acted on, so the order is part of the rule - a certificate that is
   * valid but about to expire matches the online criteria as well, and has
   * to meet the warning first.
   *
   * warningAlertSeverityId is the alert severity the warning starts on. The
   * dashboard passes the project's second alert severity ("Low" on a new
   * project), the one MonitorRecommendationSeverityMapper calls Warning;
   * without it the warning uses defaultAlertSeverityId like every other
   * default alert.
   *
   * translator is the reader's: the Dashboard passes it, so the criteria's
   * names and descriptions and the incidents' and alerts' words are written
   * in the language of the person creating the monitor. Without one they
   * are English (MonitorCriteriaInstance.getWordsTranslator).
   */
  public static getDefaultMonitorCriteria(arg: {
    monitorType: MonitorType;
    monitorName: string;
    onlineMonitorStatusId: ObjectID;
    offlineMonitorStatusId: ObjectID;
    defaultIncidentSeverityId: ObjectID;
    defaultAlertSeverityId: ObjectID;
    warningAlertSeverityId?: ObjectID | undefined;
    translator?: Translator | undefined;
  }): MonitorCriteria {
    const monitorCriteria: MonitorCriteria = new MonitorCriteria();
    const offlineCriteria: MonitorCriteriaInstance =
      MonitorCriteriaInstance.getDefaultOfflineMonitorCriteriaInstance({
        monitorType: arg.monitorType,
        monitorStatusId: arg.offlineMonitorStatusId,
        incidentSeverityId: arg.defaultIncidentSeverityId,
        alertSeverityId: arg.defaultAlertSeverityId,
        monitorName: arg.monitorName,
        translator: arg.translator,
      });

    const warningCriteria: MonitorCriteriaInstance | null =
      MonitorCriteriaInstance.getDefaultWarningMonitorCriteriaInstance({
        monitorType: arg.monitorType,
        alertSeverityId:
          arg.warningAlertSeverityId || arg.defaultAlertSeverityId,
        monitorName: arg.monitorName,
        onlineMonitorStatusId: arg.onlineMonitorStatusId,
        translator: arg.translator,
      });

    const onlineCriteria: MonitorCriteriaInstance | null =
      MonitorCriteriaInstance.getDefaultOnlineMonitorCriteriaInstance({
        monitorType: arg.monitorType,
        monitorStatusId: arg.onlineMonitorStatusId,
        monitorName: arg.monitorName,
        translator: arg.translator,
      });

    monitorCriteria.data = {
      monitorCriteriaInstanceArray: [],
    };

    if (offlineCriteria) {
      monitorCriteria.data.monitorCriteriaInstanceArray.push(offlineCriteria);
    }

    if (warningCriteria) {
      monitorCriteria.data.monitorCriteriaInstanceArray.push(warningCriteria);
    }

    if (onlineCriteria) {
      monitorCriteria.data.monitorCriteriaInstanceArray.push(onlineCriteria);
    }

    return monitorCriteria;
  }

  public static getValidationError(
    value: MonitorCriteria | null | undefined,
    monitorType: MonitorType,
  ): string | null {
    if (!value || !value.data) {
      return "Criteria are required";
    }

    if (
      !value.data.monitorCriteriaInstanceArray ||
      value.data.monitorCriteriaInstanceArray.length === 0
    ) {
      return "Criteria are required";
    }

    for (const criteria of value.data.monitorCriteriaInstanceArray) {
      const criteriaError: string | null =
        MonitorCriteriaInstance.getValidationError(criteria, monitorType);

      if (criteriaError) {
        return criteriaError;
      }
    }

    return null;
  }

  public static getNewMonitorCriteriaAsJSON(): JSONObject {
    return {
      _type: "MonitorCriteria",
      value: {
        monitorCriteriaInstanceArray: [new MonitorCriteriaInstance().toJSON()],
      },
    };
  }

  public override toJSON(): JSONObject {
    if (!this.data) {
      return MonitorCriteria.getNewMonitorCriteriaAsJSON();
    }

    return JSONFunctions.serialize({
      _type: ObjectType.MonitorCriteria,
      value: {
        monitorCriteriaInstanceArray:
          this.data.monitorCriteriaInstanceArray.map(
            (criteria: MonitorCriteriaInstance) => {
              return criteria.toJSON();
            },
          ),
      },
    });
  }

  public static override fromJSON(json: JSONObject): MonitorCriteria {
    if (json instanceof MonitorCriteria) {
      return json;
    }

    if (!json || json["_type"] !== ObjectType.MonitorCriteria) {
      throw new BadDataException("Invalid monitor criteria");
    }

    if (!json) {
      throw new BadDataException("Invalid monitor criteria");
    }

    if (!json["value"]) {
      throw new BadDataException("Invalid monitor criteria");
    }

    if (!(json["value"] as JSONObject)["monitorCriteriaInstanceArray"]) {
      throw new BadDataException("Invalid monitor criteria");
    }

    const monitorCriteriaInstanceArray: JSONArray = (
      json["value"] as JSONObject
    )["monitorCriteriaInstanceArray"] as JSONArray;

    const monitorCriteria: MonitorCriteria = new MonitorCriteria();

    monitorCriteria.data = {
      monitorCriteriaInstanceArray: monitorCriteriaInstanceArray.map(
        (json: JSONObject) => {
          return MonitorCriteriaInstance.fromJSON(json);
        },
      ),
    };

    return monitorCriteria;
  }

  public static isValid(_json: JSONObject): boolean {
    return true;
  }

  protected static override toDatabase(
    value: MonitorCriteria,
  ): JSONObject | null {
    if (value && value instanceof MonitorCriteria) {
      return (value as MonitorCriteria).toJSON();
    } else if (value) {
      return JSONFunctions.serialize(value as any);
    }

    return null;
  }

  protected static override fromDatabase(
    value: JSONObject,
  ): MonitorCriteria | null {
    if (value) {
      return MonitorCriteria.fromJSON(value);
    }

    return null;
  }

  public override toString(): string {
    return JSON.stringify(this.toJSON());
  }
}

/*
 * JSON naming a step's criteria reads back as one wherever this module is loaded: it
 * joins SerializableObjectDictionary here rather than being imported by it,
 * so a page that never reads a monitor does not download every monitor type
 * (JoinedSerializableObjects).
 */
joinSerializableObjectDictionary(ObjectType.MonitorCriteria, MonitorCriteria);

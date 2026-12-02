import Dictionary from "../../Types/Dictionary";
import MonitorCriteriaInstance from "../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../Types/Monitor/MonitorSteps";

/*
 * WHICH OF ITS INCIDENTS AND ALERTS A MONITOR RESOLVES ON ITS OWN.
 *
 * An incident or alert template on a monitor's criteria can be set to resolve
 * by itself (autoResolveIncident, autoResolveAlert): once a check no longer
 * meets the criteria that opened it, the monitor resolves it. Here, for each
 * criteria, are the templates set so, keyed by the criteria's id - what an
 * open incident or alert is matched against (its createdCriteriaId, and an
 * incident's createdIncidentTemplateId: MonitorIncident and MonitorAlert,
 * isAutoResolveConfiguredForIncident and isAutoResolveConfiguredForAlert).
 *
 * Two things ask: a check result (MonitorResource), which resolves what the
 * monitor no longer meets, and turning monitoring off (MonitorTurnedOff),
 * which resolves what the monitor can no longer resolve itself. Both read it
 * here, so they cannot disagree about which incidents and alerts are the
 * monitor's to resolve.
 *
 * A template that has no id (criteria an API client wrote before the server
 * gave templates ids) is listed as it is, without one: the criteria then
 * counts as resolving its records on its own, and a record that names no
 * template is matched on its criteria alone. A criteria with no id is left
 * out - nothing it opened can name it.
 */

export interface MonitorAutoResolveTemplateIds {
  // A criteria's id, and the ids of its incident templates that resolve on their own.
  incidents: Dictionary<Array<string>>;
  // A criteria's id, and the ids of its alert templates that resolve on their own.
  alerts: Dictionary<Array<string>>;
  /*
   * What an incident that names no template is matched by, when not by
   * `incidents`: only what a write took off criteria it kept sets it
   * (ofTemplatesRemoved). Such an incident stands for every incident
   * template of its criteria, so it is left open while its criteria has
   * one. Unset, it is matched by `incidents`, as a check matches it.
   */
  incidentsNamingNoTemplate?: Dictionary<Array<string>> | undefined;
}

// The ids of a criteria's incident and alert templates, whatever they resolve.
interface CriteriaTemplates {
  incidentIds: Set<string>;
  hasIncidents: boolean;
  alertIds: Set<string>;
  hasAlerts: boolean;
}

export default class MonitorAutoResolveTemplates {
  // Every criteria of every step of the monitor, in the order of its steps.
  public static getCriteriaInstances(
    monitorSteps: MonitorSteps | null | undefined,
  ): Array<MonitorCriteriaInstance> {
    const steps: Array<MonitorStep> =
      monitorSteps?.data?.monitorStepsInstanceArray || [];

    const criteriaInstances: Array<MonitorCriteriaInstance> = [];

    for (const step of steps) {
      for (const criteriaInstance of step?.data?.monitorCriteria?.data
        ?.monitorCriteriaInstanceArray || []) {
        if (criteriaInstance) {
          criteriaInstances.push(criteriaInstance);
        }
      }
    }

    return criteriaInstances;
  }

  public static fromCriteriaInstances(
    criteriaInstances: Array<MonitorCriteriaInstance>,
  ): MonitorAutoResolveTemplateIds {
    const templateIds: MonitorAutoResolveTemplateIds = {
      incidents: {},
      alerts: {},
    };

    for (const criteriaInstance of criteriaInstances) {
      const criteriaId: string | undefined =
        criteriaInstance?.data?.id?.toString() || undefined;

      if (!criteriaId) {
        continue;
      }

      for (const incidentTemplate of criteriaInstance.data?.incidents || []) {
        if (!incidentTemplate?.autoResolveIncident) {
          continue;
        }

        if (!templateIds.incidents[criteriaId]) {
          templateIds.incidents[criteriaId] = [];
        }

        templateIds.incidents[criteriaId]!.push(incidentTemplate.id);
      }

      for (const alertTemplate of criteriaInstance.data?.alerts || []) {
        if (!alertTemplate?.autoResolveAlert) {
          continue;
        }

        if (!templateIds.alerts[criteriaId]) {
          templateIds.alerts[criteriaId] = [];
        }

        templateIds.alerts[criteriaId]!.push(alertTemplate.id);
      }
    }

    return templateIds;
  }

  public static fromMonitorSteps(
    monitorSteps: MonitorSteps | null | undefined,
  ): MonitorAutoResolveTemplateIds {
    return MonitorAutoResolveTemplates.fromCriteriaInstances(
      MonitorAutoResolveTemplates.getCriteriaInstances(monitorSteps),
    );
  }

  /*
   * What the criteria a write takes off a monitor resolved on their own:
   * those of `before` whose id `after` no longer has. Nothing can resolve
   * what they opened once they are gone - a check is matched against the
   * monitor's criteria as they are - so the write resolves it itself
   * (MonitorCriteriaReplaced, #11266). What a criteria `after` keeps, by its
   * id, goes on resolving its records, and what it no longer has is
   * ofTemplatesRemoved's.
   */
  public static ofCriteriaRemoved(data: {
    before: MonitorSteps | null | undefined;
    after: MonitorSteps | null | undefined;
  }): MonitorAutoResolveTemplateIds {
    const kept: Map<string, CriteriaTemplates> =
      MonitorAutoResolveTemplates.getTemplatesByCriteria(data.after);

    const before: MonitorAutoResolveTemplateIds =
      MonitorAutoResolveTemplates.fromMonitorSteps(data.before);

    const removed: MonitorAutoResolveTemplateIds = {
      incidents: {},
      alerts: {},
    };

    for (const [criteriaId, templateIds] of Object.entries(before.incidents)) {
      if (!kept.has(criteriaId)) {
        removed.incidents[criteriaId] = templateIds;
      }
    }

    for (const [criteriaId, templateIds] of Object.entries(before.alerts)) {
      if (!kept.has(criteriaId)) {
        removed.alerts[criteriaId] = templateIds;
      }
    }

    return removed;
  }

  /*
   * WHAT A WRITE TOOK OUT OF THE CRITERIA IT KEPT (#11540): the incident and
   * alert templates of `before`, set to resolve on their own, of a criteria
   * `after` keeps by its id, that leave what they opened with nothing to
   * resolve it. A check resolves a record only by the templates its criteria
   * has now, and the record is its criteria's only while one of them is
   * still matched to it - the match a check makes to open no second one:
   *
   *   - an incident that names its template, by that template alone: it is
   *     left open once the template is gone from its criteria;
   *   - an alert, and an incident that names no template (opened before the
   *     server gave templates ids), by any template of its kind in the
   *     criteria: they are left open once the criteria has none of that kind.
   *
   * A record still matched to a template stays as that template says: a
   * check resolves it when the template resolves on its own, and a person
   * does when it does not - a template whose Auto Resolve the write turned
   * off, or the one the write put in its place set to be resolved by hand.
   *
   * Listed as a check reads them, with what an incident that names no
   * template is matched by apart (incidentsNamingNoTemplate): only its
   * criteria with no incident template left.
   */
  public static ofTemplatesRemoved(data: {
    before: MonitorSteps | null | undefined;
    after: MonitorSteps | null | undefined;
  }): MonitorAutoResolveTemplateIds {
    const kept: Map<string, CriteriaTemplates> =
      MonitorAutoResolveTemplates.getTemplatesByCriteria(data.after);

    const before: MonitorAutoResolveTemplateIds =
      MonitorAutoResolveTemplates.fromMonitorSteps(data.before);

    const removed: MonitorAutoResolveTemplateIds = {
      incidents: {},
      alerts: {},
      incidentsNamingNoTemplate: {},
    };

    for (const [criteriaId, templateIds] of Object.entries(before.incidents)) {
      const templates: CriteriaTemplates | undefined = kept.get(criteriaId);

      if (!templates) {
        continue;
      }

      /*
       * A template with no id opened incidents that name none: any incident
       * template of the criteria is matched to them.
       */
      const gone: Array<string> = templateIds.filter(
        (templateId: string | undefined): boolean => {
          return templateId
            ? !templates.incidentIds.has(templateId)
            : !templates.hasIncidents;
        },
      );

      if (gone.length > 0) {
        removed.incidents[criteriaId] = gone;
      }

      if (!templates.hasIncidents) {
        removed.incidentsNamingNoTemplate![criteriaId] = templateIds;
      }
    }

    for (const [criteriaId, templateIds] of Object.entries(before.alerts)) {
      const templates: CriteriaTemplates | undefined = kept.get(criteriaId);

      if (templates && !templates.hasAlerts) {
        removed.alerts[criteriaId] = templateIds;
      }
    }

    return removed;
  }

  // True when no criteria of the monitor resolves anything on its own.
  public static isEmpty(templateIds: MonitorAutoResolveTemplateIds): boolean {
    return (
      Object.keys(templateIds.incidents).length === 0 &&
      Object.keys(templateIds.alerts).length === 0
    );
  }

  /*
   * Every criteria of the steps that has an id, by its id, with the ids of
   * its incident and alert templates - each step's together, as
   * fromCriteriaInstances gathers them.
   */
  private static getTemplatesByCriteria(
    monitorSteps: MonitorSteps | null | undefined,
  ): Map<string, CriteriaTemplates> {
    const byCriteria: Map<string, CriteriaTemplates> = new Map<
      string,
      CriteriaTemplates
    >();

    for (const criteriaInstance of MonitorAutoResolveTemplates.getCriteriaInstances(
      monitorSteps,
    )) {
      const criteriaId: string | undefined =
        criteriaInstance?.data?.id?.toString() || undefined;

      if (!criteriaId) {
        continue;
      }

      const templates: CriteriaTemplates = byCriteria.get(criteriaId) || {
        incidentIds: new Set<string>(),
        hasIncidents: false,
        alertIds: new Set<string>(),
        hasAlerts: false,
      };

      for (const incidentTemplate of criteriaInstance.data?.incidents || []) {
        if (!incidentTemplate) {
          continue;
        }

        templates.hasIncidents = true;

        if (incidentTemplate.id) {
          templates.incidentIds.add(incidentTemplate.id.toString());
        }
      }

      for (const alertTemplate of criteriaInstance.data?.alerts || []) {
        if (!alertTemplate) {
          continue;
        }

        templates.hasAlerts = true;

        if (alertTemplate.id) {
          templates.alertIds.add(alertTemplate.id.toString());
        }
      }

      byCriteria.set(criteriaId, templates);
    }

    return byCriteria;
  }
}

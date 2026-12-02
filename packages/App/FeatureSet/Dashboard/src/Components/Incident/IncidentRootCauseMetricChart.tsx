import React, { FunctionComponent, ReactElement } from "react";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { StateListType } from "Common/Utils/StateOrder";
import EventRootCauseMetricChart, {
  RootCauseEventReader,
  RootCauseMoments,
  readRootCauseMomentsListBestEffort,
} from "../Telemetry/EventRootCauseMetricChart";
import { readRootCauseMonitorSteps } from "../Telemetry/RootCauseMonitorSteps";
import { MONITOR_THROUGH_RELATION_SELECT } from "../Monitor/ReadMonitorSteps";
import { EventMetricSubject } from "../../Utils/EventMetricInvestigation";
import {
  RootCauseEvent,
  getIncidentRootCauseEvent,
} from "../../Utils/EventRootCauseMetrics";

export interface ComponentProps {
  incidentId: ObjectID;
}

/*
 * How the Root Cause card reads an incident: the columns that decide what it
 * charts and when it was declared, with which monitors it is on and what
 * kind, in one read every reader of the incident may send; for one that kept
 * no metric snapshot, the steps of its monitors that read metrics, on each
 * monitor by the reader's own read (#10309); then, for a card there is, its
 * state timeline and the project's incident states, as its Overview reads
 * them.
 */
export const INCIDENT_ROOT_CAUSE_READER: RootCauseEventReader = {
  subject: EventMetricSubject.Incident,
  stateList: StateListType.IncidentState,
  readEvent: async (incidentId: ObjectID): Promise<RootCauseEvent | null> => {
    const incident: Incident | null = await ModelAPI.getItem<Incident>({
      modelType: Incident,
      id: incidentId,
      select: {
        declaredAt: true,
        impactStartedAt: true,
        telemetryQuery: true,
        seriesLabels: true,
        createdCriteriaId: true,
        monitors: MONITOR_THROUGH_RELATION_SELECT as never,
      },
    });

    return incident
      ? await readRootCauseMonitorSteps(getIncidentRootCauseEvent(incident))
      : null;
  },
  readMoments: async (incidentId: ObjectID): Promise<RootCauseMoments> => {
    const [timelines, states]: [
      Array<IncidentStateTimeline>,
      Array<IncidentState>,
    ] = await Promise.all([
      readRootCauseMomentsListBestEffort(new IncidentStateTimeline(), () => {
        return ModelAPI.getList<IncidentStateTimeline>({
          modelType: IncidentStateTimeline,
          query: {
            incidentId: incidentId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            startsAt: true,
            incidentStateId: true,
          },
          sort: {
            startsAt: SortOrder.Ascending,
          },
        });
      }),
      readRootCauseMomentsListBestEffort(new IncidentState(), () => {
        return ModelAPI.getList<IncidentState>({
          modelType: IncidentState,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            isAcknowledgedState: true,
            isResolvedState: true,
            order: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
        });
      }),
    ]);

    return {
      stateTimeline: timelines.map((timeline: IncidentStateTimeline) => {
        return {
          stateId: timeline.incidentStateId?.toString(),
          startsAt: timeline.startsAt,
        };
      }),
      states: states,
    };
  },
};

/**
 * The metrics behind an incident, beside its root cause (issue #6249): the
 * Root Cause card (EventRootCauseMetricChart), reading the incident. An
 * alert's Root Cause page shows the same card, reading the alert.
 */
const IncidentRootCauseMetricChart: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <EventRootCauseMetricChart
      eventId={props.incidentId}
      reader={INCIDENT_ROOT_CAUSE_READER}
    />
  );
};

export default IncidentRootCauseMetricChart;

import React, { FunctionComponent, ReactElement } from "react";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember from "Common/Models/DatabaseModels/IncidentEpisodeMember";
import IncidentEpisodeStateTimeline from "Common/Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { StateListType } from "Common/Utils/StateOrder";
import EventRootCauseMetricChart, {
  RootCauseEventReader,
  RootCauseMoments,
  readRootCauseMomentsItemBestEffort,
  readRootCauseMomentsListBestEffort,
} from "../Telemetry/EventRootCauseMetricChart";
import { readRootCauseMonitorSteps } from "../Telemetry/RootCauseMonitorSteps";
import { MONITOR_THROUGH_RELATION_SELECT } from "../Monitor/ReadMonitorSteps";
import {
  INCIDENT_EPISODE_FIRST_MEMBER,
  fetchFirstEpisodeMember,
} from "../EpisodeView/EpisodeFirstMember";
import { EventStateTimelineDate } from "../../Utils/EventDuration";
import { EventMetricSubject } from "../../Utils/EventMetricInvestigation";
import {
  RootCauseEvent,
  getIncidentEpisodeRootCauseEvent,
  getIncidentEpisodeRootCauseTimes,
} from "../../Utils/EventRootCauseMetrics";

export interface ComponentProps {
  incidentEpisodeId: ObjectID;
}

/*
 * How the Root Cause card reads an incident episode: its first incident, as
 * its Overview picks it (EpisodeFirstMember) - the columns that decide what
 * it charts, with which monitors it is on and what kind, and the steps of
 * those that read metrics when it kept no snapshot, on each monitor by the
 * reader's own read (#10309), as an incident's own card reads them; then,
 * for a card there is, the episode itself, as its Overview reads it: when it
 * was declared and resolved, its state timeline and the project's incident
 * states.
 */
export const INCIDENT_EPISODE_ROOT_CAUSE_READER: RootCauseEventReader = {
  subject: EventMetricSubject.IncidentEpisode,
  stateList: StateListType.IncidentState,
  readEvent: async (episodeId: ObjectID): Promise<RootCauseEvent | null> => {
    const member: Incident | null = await fetchFirstEpisodeMember<
      Incident,
      IncidentEpisodeMember
    >({
      episodeId: episodeId,
      kind: INCIDENT_EPISODE_FIRST_MEMBER,
      select: {
        _id: true,
        telemetryQuery: true,
        seriesLabels: true,
        createdCriteriaId: true,
        monitors: MONITOR_THROUGH_RELATION_SELECT as never,
      },
    });

    return member
      ? await readRootCauseMonitorSteps(
          getIncidentEpisodeRootCauseEvent(member),
        )
      : null;
  },
  readMoments: async (episodeId: ObjectID): Promise<RootCauseMoments> => {
    const [episode, timelines, states]: [
      IncidentEpisode | null,
      Array<IncidentEpisodeStateTimeline>,
      Array<IncidentState>,
    ] = await Promise.all([
      readRootCauseMomentsItemBestEffort(new IncidentEpisode(), () => {
        return ModelAPI.getItem<IncidentEpisode>({
          modelType: IncidentEpisode,
          id: episodeId,
          select: {
            declaredAt: true,
            createdAt: true,
            resolvedAt: true,
          },
        });
      }),
      readRootCauseMomentsListBestEffort(
        new IncidentEpisodeStateTimeline(),
        () => {
          return ModelAPI.getList<IncidentEpisodeStateTimeline>({
            modelType: IncidentEpisodeStateTimeline,
            query: {
              incidentEpisodeId: episodeId,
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
        },
      ),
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

    const stateTimeline: Array<EventStateTimelineDate> = timelines.map(
      (timeline: IncidentEpisodeStateTimeline): EventStateTimelineDate => {
        return {
          stateId: timeline.incidentStateId?.toString(),
          startsAt: timeline.startsAt,
        };
      },
    );

    return {
      stateTimeline: stateTimeline,
      states: states,
      times: getIncidentEpisodeRootCauseTimes({
        episode: episode,
        stateTimeline: stateTimeline,
        states: states,
      }),
    };
  },
};

/**
 * The metrics behind an incident episode, beside its root cause (issue
 * #6320): the Root Cause card an incident's page shows
 * (EventRootCauseMetricChart), reading the episode - its first incident's
 * metrics, as its Overview charts them, around the episode, with every
 * incident in it marked on the charts.
 */
const IncidentEpisodeRootCauseMetricChart: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <EventRootCauseMetricChart
      eventId={props.incidentEpisodeId}
      reader={INCIDENT_EPISODE_ROOT_CAUSE_READER}
    />
  );
};

export default IncidentEpisodeRootCauseMetricChart;

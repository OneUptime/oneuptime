import {
  getPostmortemKeyFacts,
  PostmortemKeyFacts,
} from "./PostmortemDocumentContent";
import { PostmortemIncidentFacts } from "./usePostmortemIncidentFacts";
import { getEventDurationText } from "../../../Utils/EventDuration";
import { getNotYetInStateText } from "../../../Utils/EventOverview";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import Pill from "Common/UI/Components/Pill/Pill";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import { StateListType } from "Common/Utils/StateOrder";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * THE FACTS A POSTMORTEM IS WRITTEN FROM, ABOVE IT (#12075): the incident's
 * severity, when it started, how long it took to acknowledge and to resolve,
 * and how long it lasted - read off its state timeline as its overview reads
 * them, so the two never disagree, and never typed by anyone. Time to
 * acknowledge and to resolve count to the first such state; the duration
 * runs to the incident's resolution, or on while it is open.
 */

export const STARTED: string = translationKey("Started");
export const LASTED: string = translationKey("Lasted");
export const ONGOING: string = translationKey("{{duration}} so far");

export interface ComponentProps {
  facts: PostmortemIncidentFacts;
  // For a duration that is still going.
  now?: Date | undefined;
}

const PostmortemKeyFactsStrip: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const incident: PostmortemIncidentFacts["incident"] = props.facts.incident;

  const acknowledgedStateIds: Array<string> =
    AcknowledgedStateUtil.getAcknowledgedUnresolvedStateIds({
      list: StateListType.IncidentState,
      states: props.facts.states,
    }).map((id: ObjectID): string => {
      return id.toString();
    });
  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStateIds(
    {
      list: StateListType.IncidentState,
      states: props.facts.states,
    },
  ).map((id: ObjectID): string => {
    return id.toString();
  });

  const keyFacts: PostmortemKeyFacts = getPostmortemKeyFacts({
    declaredAt: incident?.declaredAt || incident?.createdAt,
    timelines: props.facts.timelines.map((timeline: IncidentStateTimeline) => {
      return {
        stateId: timeline.incidentStateId?.toString(),
        startsAt: timeline.startsAt,
      };
    }),
    acknowledgedStateIds: acknowledgedStateIds,
    resolvedStateIds: resolvedStateIds,
  });

  const acknowledgedState: IncidentState | null =
    AcknowledgedStateUtil.getAcknowledgedState({
      list: StateListType.IncidentState,
      states: props.facts.states,
    });
  const resolvedState: IncidentState | null =
    ResolvedStateUtil.getResolvedState({
      list: StateListType.IncidentState,
      states: props.facts.states,
    });

  const start: Date | undefined = keyFacts.startedAt;
  const now: Date = props.now || OneUptimeDate.getCurrentDate();

  const timeTo: (until: Date | undefined, stateName: string) => string = (
    until: Date | undefined,
    stateName: string,
  ): string => {
    if (!start) {
      return "";
    }

    if (!until) {
      return getNotYetInStateText(
        StateListType.IncidentState,
        stateName,
        translator,
      );
    }

    return getEventDurationText(start, until);
  };

  const facts: Array<{
    label: string;
    value: ReactElement | string;
    id: string;
  }> = [
    {
      id: "severity",
      label: "Severity",
      value: incident?.incidentSeverity?.name ? (
        <Pill
          text={incident.incidentSeverity.name}
          isUserContent={true}
          color={incident.incidentSeverity.color}
        />
      ) : (
        ""
      ),
    },
    {
      id: "started",
      label: STARTED,
      value: start
        ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(start)
        : "",
    },
    {
      id: "time-to-acknowledge",
      label: "Time to acknowledge",
      value: timeTo(
        keyFacts.acknowledgedAt,
        acknowledgedState?.name || "Acknowledged",
      ),
    },
    {
      id: "time-to-resolve",
      label: "Time to resolve",
      value: timeTo(keyFacts.resolvedAt, resolvedState?.name || "Resolved"),
    },
    {
      id: "duration",
      label: LASTED,
      value: start
        ? keyFacts.durationEndsAt
          ? getEventDurationText(start, keyFacts.durationEndsAt)
          : translator.translateTemplate(ONGOING, {
              duration: getEventDurationText(start, now),
            })
        : "",
    },
  ];

  /*
   * How long it lasted only while that says something time to resolve does
   * not: while the incident is still open, or when it was resolved, opened
   * again and resolved later. Most incidents lasted their time to resolve.
   */
  const isLastedItsOwn: boolean = Boolean(
    !keyFacts.isResolved ||
      !keyFacts.resolvedAt ||
      !keyFacts.durationEndsAt ||
      keyFacts.durationEndsAt.getTime() !== keyFacts.resolvedAt.getTime(),
  );
  const shown: Array<{
    label: string;
    value: ReactElement | string;
    id: string;
  }> = facts.filter(
    (fact: { label: string; value: ReactElement | string; id: string }) => {
      return fact.id !== "duration" || isLastedItsOwn;
    },
  );

  /*
   * One quiet line under where the postmortem stands: each fact its name
   * and its value, wrapping on a narrow screen.
   */
  return (
    <dl
      className="flex flex-wrap items-center gap-x-6 gap-y-2 text-sm"
      data-testid="postmortem-key-facts"
    >
      {shown.map(
        (fact: {
          label: string;
          value: ReactElement | string;
          id: string;
        }): ReactElement => {
          return (
            <div
              key={fact.id}
              className="flex min-w-0 items-center gap-2"
              data-testid={`postmortem-fact-${fact.id}`}
            >
              <dt className="text-gray-500">
                {translator.translateText(fact.label)}
              </dt>
              <dd className="font-medium text-gray-900">
                {!props.facts.hasLoaded ? (
                  <InlineValueSkeleton />
                ) : fact.value === "" ? (
                  <EmptyValue />
                ) : (
                  fact.value
                )}
              </dd>
            </div>
          );
        },
      )}
    </dl>
  );
};

export default PostmortemKeyFactsStrip;

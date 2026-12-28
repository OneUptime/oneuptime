import {
  getPostmortemKeyFacts,
  PostmortemKeyFacts,
} from "./PostmortemDocumentContent";
import { PostmortemIncidentFacts } from "./usePostmortemIncidentFacts";
import { getEventDurationText } from "../../../Utils/EventDuration";
import { getNotYetInStateText } from "../../../Utils/EventOverview";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import Color from "Common/Types/Color";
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
 * runs to the incident's resolution, or on while it is open. The postmortem
 * printed or saved as a PDF has the same facts at its top (#13585).
 */

export const STARTED: string = translationKey("Started");
export const LASTED: string = translationKey("Lasted");
export const ONGOING: string = translationKey("{{duration}} so far");

export interface ComponentProps {
  facts: PostmortemIncidentFacts;
  // For a duration that is still going.
  now?: Date | undefined;
}

/*
 * A fact as it is shown: its name, to look up in the reader's words; its
 * value in words, empty while it is not known; and, for the severity, its
 * colour.
 */
export interface ShownPostmortemKeyFact {
  id: string;
  label: string;
  text: string;
  color?: Color | undefined;
}

// The facts shown, in order.
export const getShownPostmortemKeyFacts: (data: {
  facts: PostmortemIncidentFacts;
  translator: Translator;
  now?: Date | undefined;
}) => Array<ShownPostmortemKeyFact> = (data: {
  facts: PostmortemIncidentFacts;
  translator: Translator;
  now?: Date | undefined;
}): Array<ShownPostmortemKeyFact> => {
  const translator: Translator = data.translator;
  const incident: PostmortemIncidentFacts["incident"] = data.facts.incident;

  const acknowledgedStateIds: Array<string> =
    AcknowledgedStateUtil.getAcknowledgedUnresolvedStateIds({
      list: StateListType.IncidentState,
      states: data.facts.states,
    }).map((id: ObjectID): string => {
      return id.toString();
    });
  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStateIds(
    {
      list: StateListType.IncidentState,
      states: data.facts.states,
    },
  ).map((id: ObjectID): string => {
    return id.toString();
  });

  const keyFacts: PostmortemKeyFacts = getPostmortemKeyFacts({
    declaredAt: incident?.declaredAt || incident?.createdAt,
    timelines: data.facts.timelines.map((timeline: IncidentStateTimeline) => {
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
      states: data.facts.states,
    });
  const resolvedState: IncidentState | null =
    ResolvedStateUtil.getResolvedState({
      list: StateListType.IncidentState,
      states: data.facts.states,
    });

  const start: Date | undefined = keyFacts.startedAt;
  const now: Date = data.now || OneUptimeDate.getCurrentDate();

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

  const facts: Array<ShownPostmortemKeyFact> = [
    {
      id: "severity",
      label: "Severity",
      text: incident?.incidentSeverity?.name || "",
      color: incident?.incidentSeverity?.color,
    },
    {
      id: "started",
      label: STARTED,
      text: start
        ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(start)
        : "",
    },
    {
      id: "time-to-acknowledge",
      label: "Time to acknowledge",
      text: timeTo(
        keyFacts.acknowledgedAt,
        acknowledgedState?.name || "Acknowledged",
      ),
    },
    {
      id: "time-to-resolve",
      label: "Time to resolve",
      text: timeTo(keyFacts.resolvedAt, resolvedState?.name || "Resolved"),
    },
    {
      id: "duration",
      label: LASTED,
      text: start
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

  return facts.filter((fact: ShownPostmortemKeyFact): boolean => {
    return fact.id !== "duration" || isLastedItsOwn;
  });
};

const PostmortemKeyFactsStrip: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const shown: Array<ShownPostmortemKeyFact> = getShownPostmortemKeyFacts({
    facts: props.facts,
    translator: translator,
    now: props.now,
  });

  /*
   * One quiet line under where the postmortem stands: each fact its name
   * and its value, wrapping on a narrow screen.
   */
  return (
    <dl
      className="flex flex-wrap items-center gap-x-6 gap-y-2 text-sm"
      data-testid="postmortem-key-facts"
    >
      {shown.map((fact: ShownPostmortemKeyFact): ReactElement => {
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
              ) : fact.text === "" ? (
                <EmptyValue />
              ) : fact.id === "severity" ? (
                <Pill
                  text={fact.text}
                  isUserContent={true}
                  color={fact.color}
                />
              ) : (
                fact.text
              )}
            </dd>
          </div>
        );
      })}
    </dl>
  );
};

export default PostmortemKeyFactsStrip;

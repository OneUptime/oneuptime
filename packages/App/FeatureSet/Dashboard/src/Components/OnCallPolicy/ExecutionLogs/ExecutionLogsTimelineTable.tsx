import UserElement from "../../User/User";
import EscalationRule from "../EscalationRule/EscalationRule";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { Green, Red, Yellow } from "Common/Types/BrandColors";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import IconProp from "Common/Types/Icon/IconProp";
import OnCallDutyExecutionLogTimelineStatus from "Common/Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import { isOnCallDirectPage } from "Common/Types/OnCallDutyPolicy/OnCallDirectPage";
import {
  OnCallEmptyLevelLine,
  readOnCallEmptyLevelLine,
} from "Common/Types/OnCallDutyPolicy/OnCallEmptyLevel";
import {
  OnCallHeldChannel,
  OnCallHeldLine,
  readOnCallHeldLine,
} from "Common/Types/OnCallDutyPolicy/OnCallHeldLine";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import { isOnCallLevelSkippedByEscalationMessage } from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import { isOnCallLevelNotDeliveredMessage } from "Common/Types/OnCallDutyPolicy/OnCallUndeliveredLevel";
import {
  getOnCallDeletedLevelWords,
  ON_CALL_DELETED_LEVEL_TEMPLATE,
  ON_CALL_DELETED_LEVEL_WITH_NAME_TEMPLATE,
} from "Common/Types/OnCallDutyPolicy/OnCallRunLevel";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import DirectPageLabel from "Common/UI/Components/OnCallDirectPage/DirectPageLabel";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import FieldType from "Common/UI/Components/Types/FieldType";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";
import NotifiedVia, {
  getNotifiedViaChannels,
  NOTIFIED_VIA_TITLE,
} from "./NotifiedVia";
import {
  getOnCallTimelineStatusFilterOptions,
  ON_CALL_TIMELINE_STATUS_LABELS,
} from "./OnCallLogStatusLabels";
import OnCallDutyPolicyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLogTimeline from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import User from "Common/Models/DatabaseModels/User";
import React, { FunctionComponent, ReactElement, useState } from "react";
import ProjectUtil from "Common/UI/Utils/Project";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import ResultLine from "../../OnCallTestPage/ResultLine";
import {
  getOnCallLogStepWords,
  ON_CALL_LOG_DIALOG_LINE_CLASS_NAME,
} from "./OnCallLogLineWords";

/*
 * The card of one run's steps. It is the timeline of an on-call policy's
 * run and of a direct page alike - a direct page has no policy - so neither
 * its title nor its description names a policy.
 */
export const EXECUTION_TIMELINE_TITLE: string =
  translationKey("Execution Timeline");
export const EXECUTION_TIMELINE_DESCRIPTION: string = translationKey(
  "Who was paged, when, and whether they acknowledged. If someone was skipped or a page failed, its status message says why.",
);

/*
 * A direct page names teams, and a team can have nobody in it. Its step
 * names nobody - there was nobody to page - so it says which team that was.
 */
export const TEAM_HAS_NO_MEMBERS_TEMPLATE: string = translationKey(
  "Team {{teamName}} has no members",
);

/*
 * An escalation rule can page the next person in a schedule's rotation - the
 * backup after whoever is on call. Its step's schedule says so, and a step
 * that found nobody next says that, not that nobody was on call.
 */
export const NEXT_IN_ROTATION_LABEL: string =
  translationKey("Next in rotation");
export const NOBODY_NEXT_IN_ROTATION_LABEL: string = translationKey(
  "Nobody was next in the rotation",
);

/*
 * A level that paged nobody writes a line of its own, and the run moves on
 * from it at once rather than waiting out its wait (OnCallEmptyLevel). Its
 * step names nobody: it says why the level paged nobody - it has no
 * responders, or nobody it names could be paged (their own steps above say
 * why) - and that the policy did not wait. A line from before levels were
 * passed at once says only that nobody was paged: that run waited.
 */
export const LEVEL_HAS_NO_RESPONDERS_LABEL: string = translationKey(
  "This level has no responders",
);
export const LEVEL_PAGED_NOBODY_LABEL: string = translationKey(
  "Nobody at this level could be paged",
);
export const MOVED_ON_AT_ONCE_LABEL: string =
  translationKey("Moved on at once");

/*
 * A level none of whose pages was delivered (OnCallUndeliveredLevel,
 * #12945): every page it sent was reported undelivered, so the policy moved
 * on to the next level without waiting. Its line names nobody - each
 * person's row above says how their page failed - and says so, with "Moved
 * on at once" under it.
 */
export const LEVEL_NOT_DELIVERED_LABEL: string = translationKey(
  "No page at this level was delivered",
);

/*
 * A level the person escalating skipped for a later one: its line names
 * nobody, and says so - in grey, not the amber of a level that paged
 * nobody, since nothing went wrong (OnCallPagePassOn's level choice).
 */
export const LEVEL_SKIPPED_BY_ESCALATION_LABEL: string = translationKey(
  "The page was escalated past this level",
);

/*
 * Under the status of a person whose SMS or call was held, as they had as
 * many as the project lets its pages send somebody within a few minutes
 * (OnCallHeldLine): the step's status message says when the summary that
 * tells them of it goes out, and what became of it.
 */
export const MESSAGE_HELD_LABELS: Readonly<Record<OnCallHeldChannel, string>> =
  {
    [OnCallPageChannel.SMS]: translationKey("SMS held"),
    [OnCallPageChannel.Call]: translationKey("Call held"),
  };

/*
 * A line whose escalation rule was deleted after it was written (issue
 * #9036): the line stays, its rule cleared, and it says which level it
 * was from what it recorded as it was written - or, written before levels
 * were recorded, that its rule was deleted. The same words as the run's
 * chat message (OnCallRunLevel's ON_CALL_DELETED_LEVEL_*).
 */
export const DELETED_LEVEL_WITH_NAME_TEMPLATE: string = translationKey(
  "Level {{order}}: {{name}} (deleted)",
);
export const DELETED_LEVEL_TEMPLATE: string = translationKey(
  "Level {{order}} (deleted)",
);
export const DELETED_ESCALATION_RULE_LABEL: string = translationKey(
  "Deleted escalation rule",
);

/*
 * The words for a deleted level, in the reader's language, from what its
 * line recorded (getOnCallDeletedLevelWords picks which).
 */
export const getDeletedLevelText: (
  translator: Translator,
  line: {
    escalationRuleOrder?: number | null | undefined;
    escalationRuleName?: string | null | undefined;
  },
) => string = (
  translator: Translator,
  line: {
    escalationRuleOrder?: number | null | undefined;
    escalationRuleName?: string | null | undefined;
  },
): string => {
  const words: {
    template: string;
    values: { order?: number; name?: string };
  } = getOnCallDeletedLevelWords({
    order: line.escalationRuleOrder,
    name: line.escalationRuleName,
  });

  if (words.template === ON_CALL_DELETED_LEVEL_WITH_NAME_TEMPLATE) {
    return translator.translateTemplate(DELETED_LEVEL_WITH_NAME_TEMPLATE, {
      order: words.values.order!,
      name: words.values.name!,
    });
  }

  if (words.template === ON_CALL_DELETED_LEVEL_TEMPLATE) {
    return translator.translateTemplate(DELETED_LEVEL_TEMPLATE, {
      order: words.values.order!,
    });
  }

  return (
    translator.translateText(DELETED_ESCALATION_RULE_LABEL) ||
    DELETED_ESCALATION_RULE_LABEL
  );
};

/*
 * "Moved on at once", under the line of a level the policy did not wait
 * out: one that paged nobody, or none of whose pages was delivered.
 */
const getMovedOnAtOnceNote: (translator: Translator) => ReactElement = (
  translator: Translator,
): ReactElement => {
  return (
    <span
      data-testid="on-call-timeline-moved-on-at-once"
      className="inline-flex items-center gap-1 text-xs text-gray-500"
    >
      <Icon
        icon={IconProp.Forward}
        className="h-3 w-3 flex-shrink-0 text-gray-400"
        isMirroredRightToLeft={true}
      />
      {translator.translateText(MOVED_ON_AT_ONCE_LABEL)}
    </span>
  );
};

export interface ComponentProps {
  onCallPolicyExecutionLogId: ObjectID;
  // Told whenever the timeline was read: as it opened, and by its Refresh.
  onRead?: (() => void) | undefined;
}

const ExecutionLogTimelineTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [showViewStatusMessageModal, setShowViewStatusMessageModal] =
    useState<boolean>(false);
  /*
   * The step whose message the dialog shows: its line is worded from the
   * code read from it, with the person, team or schedule it is about, in
   * the reader's language - or drawn as written (OnCallLogLineWords, #8330).
   */
  const [statusStep, setStatusStep] =
    useState<OnCallDutyPolicyExecutionLogTimeline | null>(null);

  const getModelTable: GetReactElementFunction = (): ReactElement => {
    return (
      <ModelTable<OnCallDutyPolicyExecutionLogTimeline>
        modelType={OnCallDutyPolicyExecutionLogTimeline}
        userPreferencesKey={"on-call-policy-execution-log-timeline-table"}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          onCallDutyPolicyExecutionLogId:
            props.onCallPolicyExecutionLogId.toString(),
        }}
        id="notification-logs-timeline-table"
        name="On-Call > Execution Logs > Timeline"
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        cardProps={{
          title: EXECUTION_TIMELINE_TITLE,
          description: EXECUTION_TIMELINE_DESCRIPTION,
        }}
        selectMoreFields={{
          statusMessage: true,
          // A test page's steps are worded as its result words them (#8330).
          userNotificationEventType: true,
          // Read with every row: a row with none is a direct page's.
          onCallDutyPolicyId: true,
          /*
           * A policy's line with no rule had its rule deleted (issue #9036),
           * and says which level it was from these; one whose rule is there
           * but not readable by the reader still names its id.
           */
          onCallDutyPolicyEscalationRuleId: true,
          escalationRuleOrder: true,
          escalationRuleName: true,
          /*
           * The schedule this step targeted. Populated by the escalation runner
           * on every schedule step — including the "nobody was on call" skip,
           * which is the one row where it is the whole story. Without it, a
           * coverage-gap skip rendered as `Skipped` / `-` / `-`, indistinguishable
           * from a duplicate-notification skip.
           */
          onCallDutySchedule: {
            _id: true,
            name: true,
          },
          /*
           * Whether the step is about the next person in that schedule's
           * rotation - the backup after whoever is on call - rather than its
           * on-call person.
           */
          isNextInRotation: true,
          /*
           * The team a step is about: the one a direct page named that had
           * no members is the only thing such a step can say.
           */
          userBelongsToTeam: {
            _id: true,
            name: true,
          },
        }}
        noItemsMessage={"No notifications sent out so far."}
        onFetchSuccess={() => {
          props.onRead?.();
        }}
        showRefreshButton={true}
        showViewIdButton={true}
        actionButtons={[
          {
            title: "View Status Message",
            icon: IconProp.Error,
            buttonStyleType: ButtonStyleType.NORMAL,
            onClick: async (
              item: OnCallDutyPolicyExecutionLogTimeline,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                setStatusStep(item);
                setShowViewStatusMessageModal(true);

                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
        ]}
        filters={[
          {
            field: {
              onCallDutyPolicyEscalationRule: true,
            },
            type: FieldType.Entity,
            title: "Escalation Rule",
            filterEntityType: OnCallDutyPolicyEscalationRule,
            filterQuery: {
              projectId: ProjectUtil.getCurrentProjectId()!,
            },
            filterDropdownField: {
              label: "name",
              value: "_id",
            },
          },
          {
            field: {
              createdAt: true,
            },
            type: FieldType.Date,
            title: "Started At",
          },
          {
            field: {
              acknowledgedAt: true,
            },
            type: FieldType.Date,
            title: "Acknowledged At",
          },
          {
            field: {
              status: true,
            },
            type: FieldType.Dropdown,
            title: "Status",
            // An escalated line is stored "Passed On" and offered as Escalated.
            filterDropdownOptions: getOnCallTimelineStatusFilterOptions(),
          },
        ]}
        columns={[
          {
            field: {
              onCallDutyPolicyEscalationRule: {
                name: true,
                onCallDutyPolicyId: true,
              },
            },
            title: "Escalation Rule",
            type: FieldType.Element,
            getElement: (
              item: OnCallDutyPolicyExecutionLogTimeline,
            ): ReactElement => {
              if (item && item["onCallDutyPolicyEscalationRule"]) {
                return (
                  <EscalationRule
                    escalationRule={
                      item[
                        "onCallDutyPolicyEscalationRule"
                      ] as OnCallDutyPolicyEscalationRule
                    }
                  />
                );
              }
              /*
               * A direct page has no escalation rules: everybody it names is
               * paged at once. Its rows say so, rather than that a rule
               * could not be found.
               */
              if (item && isOnCallDirectPage(item)) {
                return <DirectPageLabel />;
              }

              /*
               * A policy's line whose rule was deleted after it was written
               * (issue #9036): its rule is cleared, and it says which level
               * it was. One whose rule is there, but not readable by the
               * reader, still names the rule's id, and says it was not found.
               */
              if (item && !item["onCallDutyPolicyEscalationRuleId"]) {
                return (
                  <span
                    data-testid="on-call-timeline-deleted-escalation-rule"
                    className="text-sm text-gray-500"
                  >
                    {getDeletedLevelText(translator, item)}
                  </span>
                );
              }

              return (
                <p>{translator.translateText("No escalation rule found.")}</p>
              );
            },
          },
          {
            field: {
              createdAt: true,
            },
            title: "Started At",
            type: FieldType.DateTime,
          },
          {
            field: {
              alertSentToUser: {
                name: true,
                email: true,
              },
            },
            title: "Notification Sent To",
            type: FieldType.Element,
            getElement: (
              item: OnCallDutyPolicyExecutionLogTimeline,
            ): ReactElement => {
              if (item["alertSentToUser"]) {
                return (
                  <UserElement
                    user={
                      BaseModel.fromJSON(item["alertSentToUser"], User) as User
                    }
                  />
                );
              }

              /*
               * A step that paged the next person in a schedule's rotation
               * but has no recipient: somebody was on call, and nobody was
               * next - the rotation has nobody else, or everybody else in it
               * is away.
               */
              if (item["onCallDutyScheduleId"] && item["isNextInRotation"]) {
                return (
                  <Pill
                    text={NOBODY_NEXT_IN_ROTATION_LABEL}
                    tone={PillTone.Warning}
                    icon={IconProp.Alert}
                    isWrapping={true}
                    dataTestId="on-call-timeline-nobody-next-in-rotation"
                  />
                );
              }

              /*
               * A step that targeted a schedule but has no recipient means the
               * schedule had nobody on call. Naming that explicitly is the
               * difference between "this row is uninteresting" and "this is why
               * the incident sat unacknowledged".
               */
              if (item["onCallDutyScheduleId"]) {
                return (
                  <Pill
                    text="No one was on call"
                    tone={PillTone.Warning}
                    icon={IconProp.Alert}
                  />
                );
              }

              /*
               * A step about a team with no recipient is a team a direct
               * page named that has no members. It says which team, where
               * "-" left the row saying nothing at all.
               */
              const teamName: string = (item["userBelongsToTeam"]?.name || "")
                .toString()
                .trim();

              if (teamName) {
                return (
                  <Pill
                    text={translator.translateTemplate(
                      TEAM_HAS_NO_MEMBERS_TEMPLATE,
                      { teamName: teamName },
                    )}
                    isUserContent={true}
                    tone={PillTone.Warning}
                    icon={IconProp.Alert}
                    isWrapping={true}
                    dataTestId="on-call-timeline-team-has-no-members"
                  />
                );
              }

              /*
               * A level skipped for a later one, picked by the person
               * escalating. A div, as the other chips of this column are:
               * the Icon draws a div, which a span cannot hold.
               */
              if (
                isOnCallLevelSkippedByEscalationMessage(
                  item["statusMessage"] as string | undefined,
                )
              ) {
                return (
                  <Pill
                    text={LEVEL_SKIPPED_BY_ESCALATION_LABEL}
                    tone={PillTone.Neutral}
                    icon={IconProp.ArrowCircleUp}
                    isWrapping={true}
                    dataTestId="on-call-timeline-level-skipped-by-escalation"
                  />
                );
              }

              /*
               * A level none of whose pages was delivered: the policy moved
               * on from it without waiting, as from a level that paged
               * nobody.
               */
              if (
                isOnCallLevelNotDeliveredMessage(
                  item["statusMessage"] as string | undefined,
                )
              ) {
                return (
                  <span
                    data-testid="on-call-timeline-level-not-delivered"
                    className="flex min-w-0 flex-col items-start gap-1"
                  >
                    <Pill
                      text={LEVEL_NOT_DELIVERED_LABEL}
                      tone={PillTone.Warning}
                      icon={IconProp.Alert}
                      isWrapping={true}
                    />
                    {getMovedOnAtOnceNote(translator)}
                  </span>
                );
              }

              /*
               * The level's own line: it paged nobody, and - since a level
               * with nobody to page is passed at once - the policy moved
               * on without waiting. "Moved on at once" sits under it, as
               * "Next in rotation" sits under a schedule's name.
               */
              const emptyLevelLine: OnCallEmptyLevelLine | null =
                readOnCallEmptyLevelLine(
                  item["statusMessage"] as string | undefined,
                );

              if (emptyLevelLine) {
                const movedOnAtOnce: boolean =
                  emptyLevelLine !== OnCallEmptyLevelLine.Legacy;

                return (
                  <span
                    data-testid="on-call-timeline-level-paged-nobody"
                    className="flex min-w-0 flex-col items-start gap-1"
                  >
                    <Pill
                      text={
                        emptyLevelLine === OnCallEmptyLevelLine.NoResponders
                          ? LEVEL_HAS_NO_RESPONDERS_LABEL
                          : LEVEL_PAGED_NOBODY_LABEL
                      }
                      tone={PillTone.Warning}
                      icon={IconProp.Alert}
                      isWrapping={true}
                    />
                    {movedOnAtOnce ? getMovedOnAtOnceNote(translator) : <></>}
                  </span>
                );
              }

              return <TableEmptyValue />;
            },
          },
          {
            /*
             * How the page reached the person named before it: the
             * channels the step keeps (NotifiedVia). Answers stay in the
             * record's feed.
             */
            field: {
              notificationChannels: true,
            },
            title: NOTIFIED_VIA_TITLE,
            type: FieldType.Element,
            disableSort: true,
            /*
             * Where the seven columns do not fit their card - beside the
             * side menu on a laptop, where whether anybody acknowledged
             * stood past the card's edge - how a person was reached and
             * through which schedule go under their name, and when they
             * acknowledged goes under the step's status (TableFit). The
             * chips say what they are; a schedule's name and a time do not.
             */
            hideBelowLargeScreen: true,
            foldInto: "alertSentToUser",
            getElement: (
              item: OnCallDutyPolicyExecutionLogTimeline,
            ): ReactElement => {
              /*
               * A step that kept no channels is the bare dash the table
               * turns into its quiet one, as for its other empty cells.
               */
              if (
                getNotifiedViaChannels(item["notificationChannels"]).length ===
                0
              ) {
                return <TableEmptyValue />;
              }

              return <NotifiedVia channels={item["notificationChannels"]} />;
            },
          },
          {
            field: {
              onCallDutySchedule: {
                name: true,
              },
            },
            title: "Schedule",
            type: FieldType.Element,
            /*
             * On a phone too: it is the only place a step says it paged the
             * next person in the rotation, and which rotation nobody was next
             * in - without it the backup's page reads like any other.
             */
            hideBelowLargeScreen: true,
            foldInto: "alertSentToUser",
            showTitleWhenFolded: true,
            getElement: (
              item: OnCallDutyPolicyExecutionLogTimeline,
            ): ReactElement => {
              if (item["onCallDutySchedule"]?.name) {
                /*
                 * The backup after whoever is on call: the schedule, with
                 * "Next in rotation" under it, so the row says why this
                 * person was paged.
                 */
                if (item["isNextInRotation"]) {
                  return (
                    <span
                      data-testid="on-call-timeline-next-in-rotation"
                      className="flex min-w-0 flex-col"
                    >
                      <span className="text-sm text-gray-700">
                        {item["onCallDutySchedule"].name.toString()}
                      </span>
                      <span className="inline-flex items-center gap-1 text-xs text-gray-500">
                        <Icon
                          icon={IconProp.Forward}
                          className="h-3 w-3 flex-shrink-0 text-gray-400"
                        />
                        {translator.translateText(NEXT_IN_ROTATION_LABEL)}
                      </span>
                    </span>
                  );
                }

                return (
                  <span className="text-sm text-gray-700">
                    {item["onCallDutySchedule"].name.toString()}
                  </span>
                );
              }

              return <TableEmptyValue />;
            },
          },
          {
            field: {
              acknowledgedAt: true,
            },
            title: "Acknowledged At",
            type: FieldType.DateTime,
            hideBelowLargeScreen: true,
            foldInto: "status",
            showTitleWhenFolded: true,
          },
          {
            field: {
              status: true,
            },
            title: "Status",
            type: FieldType.Element,

            getElement: (
              item: OnCallDutyPolicyExecutionLogTimeline,
            ): ReactElement => {
              if (
                item["status"] ===
                OnCallDutyExecutionLogTimelineStatus.NotificationSent
              ) {
                const held: OnCallHeldLine | null = readOnCallHeldLine(
                  item["statusMessage"] || "",
                );

                return (
                  <span className="flex min-w-0 flex-col items-start gap-1">
                    <Pill
                      color={Green}
                      text={
                        ON_CALL_TIMELINE_STATUS_LABELS[
                          OnCallDutyExecutionLogTimelineStatus.NotificationSent
                        ]
                      }
                    />
                    {held ? (
                      <span
                        data-testid="on-call-timeline-message-held"
                        className="inline-flex items-center gap-1 text-xs text-gray-500"
                      >
                        <Icon
                          icon={IconProp.Clock}
                          className="h-3 w-3 flex-shrink-0 text-gray-400"
                        />
                        {translator.translateText(
                          MESSAGE_HELD_LABELS[held.channel],
                        )}
                      </span>
                    ) : (
                      <></>
                    )}
                  </span>
                );
              } else if (
                item["status"] ===
                OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged
              ) {
                return (
                  <Pill
                    color={Green}
                    text={
                      ON_CALL_TIMELINE_STATUS_LABELS[
                        OnCallDutyExecutionLogTimelineStatus
                          .SuccessfullyAcknowledged
                      ]
                    }
                  />
                );
              } else if (
                item["status"] === OnCallDutyExecutionLogTimelineStatus.Error
              ) {
                return (
                  <Pill
                    color={Red}
                    text={
                      ON_CALL_TIMELINE_STATUS_LABELS[
                        OnCallDutyExecutionLogTimelineStatus.Error
                      ]
                    }
                  />
                );
              } else if (
                item["status"] === OnCallDutyExecutionLogTimelineStatus.Skipped
              ) {
                return (
                  <Pill
                    color={Yellow}
                    text={
                      ON_CALL_TIMELINE_STATUS_LABELS[
                        OnCallDutyExecutionLogTimelineStatus.Skipped
                      ]
                    }
                  />
                );
              } else if (
                item["status"] ===
                OnCallDutyExecutionLogTimelineStatus.Executing
              ) {
                return (
                  <Pill
                    color={Yellow}
                    text={
                      ON_CALL_TIMELINE_STATUS_LABELS[
                        OnCallDutyExecutionLogTimelineStatus.Executing
                      ]
                    }
                  />
                );
              } else if (
                item["status"] === OnCallDutyExecutionLogTimelineStatus.Started
              ) {
                return (
                  <Pill
                    color={Yellow}
                    text={
                      ON_CALL_TIMELINE_STATUS_LABELS[
                        OnCallDutyExecutionLogTimelineStatus.Started
                      ]
                    }
                  />
                );
              } else if (
                // They could not take it, and escalated it (stored "Passed On").
                item["status"] === OnCallDutyExecutionLogTimelineStatus.PassedOn
              ) {
                return (
                  <Pill
                    color={Yellow}
                    text={
                      ON_CALL_TIMELINE_STATUS_LABELS[
                        OnCallDutyExecutionLogTimelineStatus.PassedOn
                      ]
                    }
                  />
                );
              } else if (
                /*
                 * Another policy is paging them already, and its page stands
                 * for this one (OnCallPageMerge): reached, as a page sent is.
                 */
                item["status"] ===
                OnCallDutyExecutionLogTimelineStatus.AlreadyPaged
              ) {
                return (
                  <Pill
                    color={Green}
                    text={
                      ON_CALL_TIMELINE_STATUS_LABELS[
                        OnCallDutyExecutionLogTimelineStatus.AlreadyPaged
                      ]
                    }
                  />
                );
              }

              return (
                <Pill
                  color={Red}
                  text={
                    ON_CALL_TIMELINE_STATUS_LABELS[
                      OnCallDutyExecutionLogTimelineStatus.Error
                    ]
                  }
                />
              );
            },
          },
        ]}
      />
    );
  };

  return (
    <>
      {getModelTable()}

      {showViewStatusMessageModal ? (
        <ConfirmModal
          title={"Status Message"}
          description={
            <ResultLine
              statusMessage={statusStep?.statusMessage || ""}
              words={
                statusStep
                  ? getOnCallLogStepWords(translator, {
                      statusMessage: statusStep.statusMessage,
                      userNotificationEventType:
                        statusStep.userNotificationEventType,
                      userName:
                        statusStep.alertSentToUser?.name?.toString() ||
                        statusStep.alertSentToUser?.email?.toString(),
                      teamName: statusStep.userBelongsToTeam?.name?.toString(),
                      scheduleName:
                        statusStep.onCallDutySchedule?.name?.toString(),
                    })
                  : null
              }
              className={ON_CALL_LOG_DIALOG_LINE_CLASS_NAME}
              dataTestId="execution-log-timeline-status-message"
            />
          }
          submitButtonText={"Close"}
          onSubmit={async () => {
            setShowViewStatusMessageModal(false);
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default ExecutionLogTimelineTable;

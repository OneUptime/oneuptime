import { buildNotificationSms } from "../../Utils/Sms/NotificationSms";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import { OnCreate, OnDelete } from "../Types/Database/Hooks";
import OnCallDutyPolicyEscalationRuleResponderService, {
  EscalationRuleResponder,
} from "./OnCallDutyPolicyEscalationRuleResponderService";
import Model from "../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import Dictionary from "../../Types/Dictionary";
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import { EmailEnvelope } from "../../Types/Email/EmailMessage";
import { SMSMessage } from "../../Types/SMS/SMS";
import UserNotificationSettingService from "./UserNotificationSettingService";
import NotificationSettingEventType from "../../Types/NotificationSetting/NotificationSettingEventType";
import { CallRequestMessage } from "../../Types/Call/CallRequest";
import DeleteBy from "../Types/Database/DeleteBy";
import OnCallDutyPolicyScheduleService from "./OnCallDutyPolicyScheduleService";
import OnCallDutyPolicySchedule from "../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyFeedService from "./OnCallDutyPolicyFeedService";
import { OnCallDutyPolicyFeedEventType } from "../../Models/DatabaseModels/OnCallDutyPolicyFeed";
import { Gray500, Red500 } from "../../Types/BrandColors";
import PushNotificationMessage from "../../Types/PushNotification/PushNotificationMessage";
import PushNotificationUtil from "../Utils/PushNotificationUtil";
import { createWhatsAppMessageFromTemplate } from "../Utils/WhatsAppTemplateUtil";
import { WhatsAppMessagePayload } from "../../Types/WhatsApp/WhatsAppMessage";
import OnCallDutyPolicyTimeLogService from "./OnCallDutyPolicyTimeLogService";
import OneUptimeDate from "../../Types/Date";
import logger, { LogAttributes } from "../Utils/Logger";
import { OnCallShiftChangeReason } from "../Utils/OnCall/OnCallShiftChangeListeners";
import OnCallChatText from "../Utils/OnCall/OnCallChatText";
import FeedMarkdown, {
  mdText,
  MarkdownText,
} from "../../Utils/Markdown/FeedMarkdown";
import OnDutyPoliciesCache from "../Utils/OnCall/OnDutyPoliciesCache";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import SharedReads from "../Utils/SharedReads";
import EscalationRuleReach, {
  EVERY_PATH,
  EscalationRuleOfReach,
  RulePath,
  RuleReach,
} from "../Utils/OnCall/EscalationRuleReach";
import {
  ESCALATION_RULE_SCHEDULE_INDEX,
  EscalationRuleNames,
  getScheduleOnRuleAlreadyRefusal,
} from "../../Types/OnCallDutyPolicy/EscalationRuleResponderOnce";

export class Service extends OnCallDutyPolicyEscalationRuleResponderService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * One row per schedule on a rule for each way the rule pages it: whoever
   * is on call in it, and the next person in its rotation, are two rows
   * (EscalationRuleResponderOnce).
   */
  protected getResponderIndexName(): string {
    return ESCALATION_RULE_SCHEDULE_INDEX;
  }

  protected readResponder(data: Model): EscalationRuleResponder | null {
    const ruleId: ObjectID | null = this.readRuleId(data);
    const scheduleId: ObjectID | null = RelationIdUtil.readConsistent(
      data as unknown as Record<string, unknown>,
      ["onCallDutyPolicyScheduleId", "onCallDutyPolicySchedule"],
      "On-call schedule",
    );

    if (!ruleId || !scheduleId) {
      return null;
    }

    return {
      ruleId: ruleId,
      columns: {
        onCallDutyPolicyScheduleId: scheduleId,
        // Left out, the column's own default: whoever is on call is paged.
        pageNextInRotation: Boolean(data.pageNextInRotation),
      },
    };
  }

  // "... pages whoever is on call in the on-call schedule "Primary" already".
  protected async getAlreadyOnRuleRefusal(data: {
    responder: EscalationRuleResponder;
    rule: EscalationRuleNames | null;
    projectId: ObjectID | null;
  }): Promise<string> {
    const schedule: OnCallDutyPolicySchedule | null =
      await OnCallDutyPolicyScheduleService.findOneById({
        id: data.responder.columns["onCallDutyPolicyScheduleId"] as ObjectID,
        select: {
          name: true,
        },
        props: {
          isRoot: true,
        },
      });

    return getScheduleOnRuleAlreadyRefusal({
      rule: data.rule,
      schedule: schedule?.name?.toString() || "",
      pagesNextInRotation:
        data.responder.columns["pageNextInRotation"] === true,
    });
  }

  /**
   * Attaching to / detaching from a policy changes the schedule's policy
   * context (which overrides apply, and which policies its calendar events
   * list), so it is a configuration change for the calendar feeds and the
   * reminders: bump shiftConfigVersion, purge the feed caches, notify the
   * listeners. Runs after the roster refresh; never throws.
   */
  private async propagateAttachmentChange(
    onCallDutyPolicyScheduleId: ObjectID | null | undefined,
    projectId: ObjectID | null | undefined,
  ): Promise<void> {
    if (!onCallDutyPolicyScheduleId) {
      return;
    }

    await OnCallDutyPolicyScheduleService.propagateShiftConfigChange({
      scheduleIds: [onCallDutyPolicyScheduleId],
      projectId: projectId || null,
      reason: OnCallShiftChangeReason.PolicyAttachmentChanged,
    });
  }

  /**
   * Re-resolve and persist the schedule's roster after it is attached to, or
   * detached from, an on-call policy.
   *
   * The persisted roster columns are derived state, and one of their inputs is
   * WHICH policies escalate to the schedule: a schedule attached to exactly one
   * policy is resolved in that policy's context, so its policy-scoped user
   * overrides count, and a schedule attached to none or to several is resolved
   * policy-blind (OnCallDutyPolicyScheduleService.getSingleAttachedPolicyId).
   * Attaching or detaching therefore changes the correct answer, and every other
   * input — layers, layer users, overrides — already refreshes on change.
   *
   * Without this the roster stayed on the pre-attach answer until the next
   * natural hand-off, so the schedule page's "X is currently on the roster"
   * banner and the "On Call Now" column named the originally-scheduled user for
   * the whole override window while alert routing paged the substitute.
   * https://github.com/OneUptime/oneuptime/issues/3411
   *
   * Best-effort: an attach must not fail because a roster could not be
   * recomputed, and the refresh is idempotent (an unaffected schedule simply
   * resolves to the same roster and diffs to "no change", so no duplicate
   * hand-off notification is sent).
   */
  private async refreshScheduleRoster(
    onCallDutyPolicyScheduleId: ObjectID | null | undefined,
  ): Promise<void> {
    if (!onCallDutyPolicyScheduleId) {
      return;
    }

    try {
      await OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule(
        onCallDutyPolicyScheduleId,
      );
    } catch (err) {
      logger.error(
        "Error refreshing the roster after an on-call schedule was attached to or detached from a policy (best-effort).",
      );
      logger.error(err);
    }
  }

  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    const createdItemId: ObjectID = createdItem.id!;

    if (!createdItemId) {
      throw new BadDataException("Created item does not have an ID");
    }

    /*
     * The row's ids are read from its own columns (getRuleOfRow), which
     * every row holds: the schedule, the policy and the rule are joined for
     * their names alone (#10970).
     */
    const createdModel: Model | null = await this.findOneById({
      id: createdItemId,
      select: {
        projectId: true,
        onCallDutyPolicyScheduleId: true,
        onCallDutyPolicyId: true,
        onCallDutyPolicyEscalationRuleId: true,
        pageNextInRotation: true,
        onCallDutyPolicySchedule: {
          name: true,
        },
        onCallDutyPolicyEscalationRule: {
          name: true,
          _id: true,
          order: true,
        },
        onCallDutyPolicy: {
          name: true,
          _id: true,
        },
        createdByUserId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!createdModel) {
      throw new BadDataException("Created item does not have an ID");
    }

    if (!createdModel.onCallDutyPolicyScheduleId) {
      throw new BadDataException(
        "Created item does not have a onCallDutyPolicyScheduleId",
      );
    }

    /*
     * Bring the persisted roster in line with the new policy attachment before
     * anything below can return early. See refreshScheduleRoster.
     */
    await this.refreshScheduleRoster(createdModel.onCallDutyPolicyScheduleId);

    await this.propagateAttachmentChange(
      createdModel.onCallDutyPolicyScheduleId,
      createdModel.projectId,
    );

    /*
     * Whoever is on call in the schedule is paged by the rule now - told once
     * the roster the attachment changes is written, so nothing built before
     * that is kept after it.
     */
    await OnDutyPoliciesCache.forgetProjects([
      createdModel.projectId || createdItem.projectId,
    ]);

    const rule: EscalationRuleOfReach = this.getRuleOfRow(createdModel);

    // send notification to the new current user.

    // Whoever is on call in it for this policy: its own overrides apply.
    const userOnSchedule: ObjectID | null =
      await OnCallDutyPolicyScheduleService.getCurrentUserIdInSchedule(
        createdModel.onCallDutyPolicyScheduleId,
        {
          onCallDutyPolicyId: rule.policyId || undefined,
        },
      );

    /*
     * Record the attachment in the policy feed BEFORE the early return below.
     *
     * This used to sit at the bottom of the method, after `if (!userOnSchedule)
     * return`, so attaching a schedule that happened to have nobody on call at
     * that instant produced no feed item and no workspace message at all — the
     * audit trail silently depended on the roster state at the moment of the
     * click. Note the asymmetry it created: the delete path emits its feed item
     * from onBeforeDelete, which runs unconditionally, so removals were always
     * recorded while additions could vanish.
     *
     * When nobody is on call, the entry says so — attaching a schedule that
     * currently pages no one is exactly the thing an operator wants to see.
     */
    const feedOnCallDutyPolicyId: ObjectID | null = rule.policyId;

    /*
     * A rule that pages the next person in the schedule's rotation - the
     * backup after whoever is on call - says so in the feed, and does not
     * page the person on call: they are not told they were added, and no
     * on-call time is logged for them through this rule.
     */
    const pagesNextInRotation: boolean = Boolean(
      createdModel.pageNextInRotation,
    );

    if (feedOnCallDutyPolicyId) {
      const noCoverageSuffix: MarkdownText = userOnSchedule
        ? FeedMarkdown.empty()
        : mdText` ⚠️ **No one is currently on call in this schedule**, so alerts escalating to this rule will not notify anyone until coverage resumes.`;

      const policyLink: string = (
        await OnCallDutyPolicyService.getOnCallDutyPolicyLinkInDashboard(
          createdModel.projectId!,
          feedOnCallDutyPolicyId,
        )
      ).toString();

      await OnCallDutyPolicyFeedService.createOnCallDutyPolicyFeedItem({
        onCallDutyPolicyId: feedOnCallDutyPolicyId,
        projectId: createdModel.projectId!,
        onCallDutyPolicyFeedEventType:
          OnCallDutyPolicyFeedEventType.OnCallDutyScheduleAdded,
        displayColor: userOnSchedule ? Gray500 : Red500,
        feedInfoInMarkdown:
          mdText`📅 Added on-call schedule **${createdModel.onCallDutyPolicySchedule?.name || ""}**${pagesNextInRotation ? mdText` (next in rotation)` : FeedMarkdown.empty()} from the [On-Call Policy ${createdModel.onCallDutyPolicy?.name || ""}](${policyLink}) escalation rule **${createdModel.onCallDutyPolicyEscalationRule?.name}** with order **${createdModel.onCallDutyPolicyEscalationRule?.order}**.${noCoverageSuffix}`.toString(),
        // The channels hear which schedule and the policy (issue #7549).
        chatInfoInMarkdown: OnCallChatText.policyChange({
          emoji: "📅",
          isAdded: true,
          what: mdText`schedule **${createdModel.onCallDutyPolicySchedule?.name || ""}**${pagesNextInRotation ? mdText` (next in rotation)` : FeedMarkdown.empty()}`,
          policy: OnCallChatText.policy({
            name: createdModel.onCallDutyPolicy?.name || "",
            link: policyLink,
          }),
          then: userOnSchedule
            ? undefined
            : mdText`⚠️ Nobody is on call in it right now.`,
        }).toString(),
        userId: createdModel.createdByUserId || undefined,
        workspaceNotification: {
          sendWorkspaceNotification: true,
          leadWithAuthor: true,
        },
      });
    }

    if (!userOnSchedule || pagesNextInRotation) {
      return createdItem;
    }

    /*
     * Who the rule pages now, and through what (EscalationRuleReach): the
     * schedule pages whoever is on call in it while they are a member of the
     * project - someone only invited is paged once they join, and nothing
     * reaches them before, not this message nor an on-call time log. They
     * hear "added" once for the rule: not when a row made before this one
     * pages them already - by name, through one of its teams, or another of
     * its schedules they are on call in. A read that fails tells and logs
     * them as before.
     */
    const reach: RuleReach | null = await EscalationRuleReach.readOrNull({
      ...rule,
      withSchedules: true,
    });
    const paths: Array<RulePath> | null = reach
      ? EscalationRuleReach.getPaths(reach, userOnSchedule)
      : null;

    if (paths && !EscalationRuleReach.isPagedByRow(paths, createdItemId)) {
      return createdItem;
    }

    const isNewToRule: boolean =
      !paths ||
      !EscalationRuleReach.wasPagedBefore({
        paths: paths,
        rowId: createdItemId,
        kinds: EVERY_PATH,
      });

    /*
     * Open the roster user's on-call time log for this schedule/rule/policy.
     * Mirrors onDeleteSuccess's endTimeLogForUser (detaching a schedule closes
     * the log, so attaching must open it). Without this, attaching a schedule
     * whose roster user is ALREADY established never opened a log — the roster
     * refresh only opens one when the current user CHANGES — so the whole stint
     * went unrecorded in on-call reporting and the later detach's
     * endTimeLogForUser was a no-op (audit M1). startTimeLogForUser is idempotent
     * (open-log dedup), so a later natural handoff re-opening the same log is a
     * no-op.
     */
    if (
      rule.policyId &&
      rule.ruleId &&
      createdModel.projectId &&
      createdModel.onCallDutyPolicyScheduleId
    ) {
      OnCallDutyPolicyTimeLogService.startTimeLogForUser({
        projectId: createdModel.projectId,
        onCallDutyPolicyId: rule.policyId,
        onCallDutyPolicyEscalationRuleId: rule.ruleId,
        userId: userOnSchedule,
        onCallDutyPolicyScheduleId: createdModel.onCallDutyPolicyScheduleId,
        startsAt: OneUptimeDate.getCurrentDate(),
      }).catch((error: Error) => {
        logger.error(error, {
          projectId: createdModel.projectId?.toString(),
          userId: userOnSchedule?.toString(),
        } as LogAttributes);
      });
    }

    const scheduleName: string =
      createdModel.onCallDutyPolicySchedule?.name || "No name provided";

    const sendEmailToUserId: ObjectID | undefined | null = userOnSchedule;
    const projectId: ObjectID | undefined = createdModel.projectId;
    const onCallDutyPolicyId: ObjectID | null = rule.policyId;

    // The message names the policy: a row without one tells nobody.
    if (
      !sendEmailToUserId ||
      !isNewToRule ||
      !projectId ||
      !onCallDutyPolicyId
    ) {
      return createdItem;
    }

    const vars: Dictionary<string> = {
      onCallPolicyName:
        createdModel.onCallDutyPolicy?.name || "No name provided",
      escalationRuleName:
        createdModel.onCallDutyPolicyEscalationRule?.name || "No name provided",
      escalationRuleOrder:
        createdModel.onCallDutyPolicyEscalationRule?.order?.toString() ||
        "No order provided",
      reason: "You are currently on roster for schedule " + scheduleName,
      onCallPolicyViewLink: (
        await OnCallDutyPolicyService.getOnCallDutyPolicyLinkInDashboard(
          projectId,
          onCallDutyPolicyId,
        )
      ).toString(),
    };

    // Notify the current user about being added to the schedule.
    const emailMessage: EmailEnvelope = {
      templateType: EmailTemplateType.UserAddedToOnCallPolicy,
      vars: vars,
      subject: `You have been added to the on-call policy ${createdModel.onCallDutyPolicy?.name} for schedule ${scheduleName}`,
      isSubjectLiteral: true,
    };

    const sms: SMSMessage = {
      message: buildNotificationSms(
        `You have been added to the on-call policy ${createdModel.onCallDutyPolicy?.name} for schedule ${scheduleName} and escalation rule ${createdModel.onCallDutyPolicyEscalationRule?.name} with order ${createdModel.onCallDutyPolicyEscalationRule?.order}.`,
      ),
    };

    const callMessage: CallRequestMessage = {
      data: [
        {
          sayMessage: `This is a message from OneUptime. You have been added to the on-call policy ${createdModel.onCallDutyPolicy?.name} for schedule ${scheduleName} and escalation rule ${createdModel.onCallDutyPolicyEscalationRule?.name} with order ${createdModel.onCallDutyPolicyEscalationRule?.order}. To unsubscribe from this notification, go to User Settings in the OneUptime Dashboard. Goodbye.`,
        },
      ],
    };

    const pushMessage: PushNotificationMessage =
      PushNotificationUtil.createOnCallPolicyAddedNotification({
        policyName: createdModel.onCallDutyPolicy?.name || "No name provided",
      });

    const eventType: NotificationSettingEventType =
      NotificationSettingEventType.SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY;

    const whatsAppMessage: WhatsAppMessagePayload =
      createWhatsAppMessageFromTemplate({
        eventType,
        templateVariables: {
          on_call_policy_name:
            createdModel.onCallDutyPolicy?.name || "No name provided",
          schedule_name: scheduleName,
          on_call_context: `schedule ${scheduleName}`,
          policy_link: vars["onCallPolicyViewLink"] || "",
        },
      });

    await UserNotificationSettingService.sendUserNotification({
      userId: sendEmailToUserId,
      projectId: projectId,
      emailEnvelope: emailMessage,
      smsMessage: sms,
      callRequestMessage: callMessage,
      pushNotificationMessage: pushMessage,
      whatsAppMessage,
      eventType,
    });

    /*
     * The "schedule added" feed item is emitted above, before the
     * no-one-on-call early return, so it is recorded unconditionally.
     */

    return createdItem;
  }

  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    // The rows the delete removes, and the delete held to them.
    const itemsToFetchBeforeDelete: Array<Model> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        projectId: true,
        onCallDutyPolicyScheduleId: true,
        // The ids from the row's own columns (getRuleOfRow, #10970).
        onCallDutyPolicyId: true,
        onCallDutyPolicyEscalationRuleId: true,
        pageNextInRotation: true,
        onCallDutyPolicySchedule: {
          name: true,
          _id: true,
        },
        onCallDutyPolicyEscalationRule: {
          name: true,
          _id: true,
          order: true,
        },
        onCallDutyPolicy: {
          name: true,
          _id: true,
        },
      });

    const deleteByUserId: ObjectID | undefined =
      deleteBy.deletedByUser?.id || deleteBy.props.userId;
    for (const item of itemsToFetchBeforeDelete) {
      const onCallDutyPolicyId: ObjectID | null =
        this.getRuleOfRow(item).policyId;
      const projectId: ObjectID | undefined = item.projectId;

      if (onCallDutyPolicyId && projectId) {
        const onCallDutyPolicyName: string | null =
          item.onCallDutyPolicy?.name || "No name provided";

        const onCallSchedule: OnCallDutyPolicySchedule | undefined =
          item.onCallDutyPolicySchedule;

        if (!onCallSchedule) {
          continue;
        }

        const policyLink: string = (
          await OnCallDutyPolicyService.getOnCallDutyPolicyLinkInDashboard(
            projectId,
            onCallDutyPolicyId,
          )
        ).toString();

        await OnCallDutyPolicyFeedService.createOnCallDutyPolicyFeedItem({
          onCallDutyPolicyId: onCallDutyPolicyId,
          projectId: projectId,
          /*
           * A schedule taken out of an escalation rule, which it was filed
           * as an owner team removed: a change to the policy (issue #7549).
           */
          onCallDutyPolicyFeedEventType:
            OnCallDutyPolicyFeedEventType.OnCallDutyScheduleRemoved,
          displayColor: Red500,
          feedInfoInMarkdown:
            mdText`📅 Removed on-call schedule **${onCallSchedule.name}**${item.pageNextInRotation ? mdText` (next in rotation)` : FeedMarkdown.empty()} from the [On-Call Policy ${onCallDutyPolicyName}](${policyLink}) escalation rule ${item.onCallDutyPolicyEscalationRule?.name} with order ${item.onCallDutyPolicyEscalationRule?.order}.`.toString(),
          chatInfoInMarkdown: OnCallChatText.policyChange({
            emoji: "📅",
            isAdded: false,
            what: mdText`schedule **${onCallSchedule.name || ""}**${item.pageNextInRotation ? mdText` (next in rotation)` : FeedMarkdown.empty()}`,
            policy: OnCallChatText.policy({
              name: onCallDutyPolicyName || "",
              link: policyLink,
            }),
          }).toString(),
          userId: deleteByUserId || undefined,
          workspaceNotification: {
            sendWorkspaceNotification: true,
            leadWithAuthor: true,
          },
        });
      }
    }

    return {
      deleteBy,
      carryForward: {
        deletedItems: itemsToFetchBeforeDelete,
      },
    };
  }

  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const deletedItems: Array<Model> = onDelete.carryForward.deletedItems;

    /*
     * Detaching changes the schedule's policy context just as attaching does, so
     * its roster has to be re-resolved here too. Deduped by schedule: removing a
     * schedule from several escalation rules of one policy is one context
     * change, not several. See refreshScheduleRoster.
     */
    const refreshedScheduleIds: Set<string> = new Set<string>();
    for (const deletedItem of deletedItems) {
      const scheduleId: string | undefined =
        deletedItem.onCallDutyPolicyScheduleId?.toString();
      if (!scheduleId || refreshedScheduleIds.has(scheduleId)) {
        continue;
      }
      refreshedScheduleIds.add(scheduleId);
      await this.refreshScheduleRoster(deletedItem.onCallDutyPolicyScheduleId);
      await this.propagateAttachmentChange(
        deletedItem.onCallDutyPolicyScheduleId,
        deletedItem.projectId,
      );
    }

    // Nobody on call in the schedule is on duty for the rule any more.
    await OnDutyPoliciesCache.forgetProjects(
      deletedItems.map((deletedItem: Model) => {
        return deletedItem.projectId;
      }),
    );

    // Who each rule still pages, read after the rows went (EscalationRuleReach).
    const reachByRule: Map<string, RuleReach | null> =
      await EscalationRuleReach.readEach({
        rules: deletedItems
          .filter((deletedItem: Model): boolean => {
            return !deletedItem.pageNextInRotation;
          })
          .map((deletedItem: Model): EscalationRuleOfReach => {
            return this.getRuleOfRow(deletedItem);
          }),
        withSchedules: true,
      });

    // One message for one person on one rule, however many of its schedules went.
    const told: Set<string> = new Set<string>();

    /*
     * Whoever is on call in each schedule for its policy - its own overrides
     * apply - read for every row before anybody is told, so that one pass
     * names everybody the rows may tell. A read that fails here is made
     * again in its row's turn, as it was: the rows before it still tell
     * their people.
     */
    const userOnScheduleOfRow: Map<Model, ObjectID | null> = new Map<
      Model,
      ObjectID | null
    >();

    for (const deletedItem of deletedItems) {
      const scheduleId: ObjectID | undefined =
        deletedItem.onCallDutyPolicyScheduleId;
      const rule: EscalationRuleOfReach = this.getRuleOfRow(deletedItem);

      // The rows the loop below reads for: none it passes over.
      if (
        deletedItem.pageNextInRotation ||
        !scheduleId ||
        !deletedItem.projectId ||
        !rule.ruleId ||
        !rule.policyId
      ) {
        continue;
      }

      try {
        userOnScheduleOfRow.set(
          deletedItem,
          await OnCallDutyPolicyScheduleService.getCurrentUserIdInSchedule(
            scheduleId,
            {
              onCallDutyPolicyId: rule.policyId,
            },
          ),
        );
      } catch {
        // Read again in its row's turn.
      }
    }

    /*
     * One pass that names everybody the rows may tell - whoever is on call
     * in each schedule that nothing else on its rule pages: what their
     * notifications read of each of them - their setting for the event,
     * their verified emails and numbers - is read once for all of them
     * (SharedReads, #12689), each handed what a read of their own finds.
     */
    await SharedReads.newPass({
      people: Array.from(userOnScheduleOfRow.entries()).map(
        ([deletedItem, userId]: [Model, ObjectID | null]): ObjectID | null => {
          if (!userId) {
            return null;
          }

          const reach: RuleReach | null | undefined = reachByRule.get(
            EscalationRuleReach.getRuleKey(this.getRuleOfRow(deletedItem)),
          );

          return reach && EscalationRuleReach.getPaths(reach, userId).length > 0
            ? null
            : userId;
        },
      ),
    }).run(async (): Promise<void> => {
      for (const deletedItem of deletedItems) {
        /*
         * A row that paged the next person in the rotation never paged the
         * person on call: it opened no time log for them and told them
         * nothing when it was added, so there is nothing to close or say.
         */
        if (deletedItem.pageNextInRotation) {
          continue;
        }

        const scheduleId: ObjectID | undefined =
          deletedItem.onCallDutyPolicyScheduleId;
        const projectId: ObjectID | undefined = deletedItem.projectId;
        const rule: EscalationRuleOfReach = this.getRuleOfRow(deletedItem);
        const onCallDutyPolicyId: ObjectID | null = rule.policyId;
        const ruleId: ObjectID | undefined = rule.ruleId;

        // Without them the row names no log to end and nobody to tell.
        if (!scheduleId || !projectId || !ruleId || !onCallDutyPolicyId) {
          continue;
        }

        // Read before anybody was told, or again now when that read failed.
        const userOnSchedule: ObjectID | null = userOnScheduleOfRow.has(
          deletedItem,
        )
          ? userOnScheduleOfRow.get(deletedItem) || null
          : await OnCallDutyPolicyScheduleService.getCurrentUserIdInSchedule(
              scheduleId,
              {
                onCallDutyPolicyId: onCallDutyPolicyId,
              },
            );

        if (!userOnSchedule) {
          continue;
        }

        /*
         * Close the roster user's open on-call time log for this schedule/rule/
         * policy. Roster handoffs open a time log keyed by schedule + rule + policy
         * (OnCallDutyPolicyScheduleService.startTimeLogForUser); the user-link and
         * team-link delete handlers close theirs, but detaching a SCHEDULE from the
         * rule left the log open forever, so the roster user kept showing as
         * on-call in reporting (audit F18).
         */
        OnCallDutyPolicyTimeLogService.endTimeLogForUser({
          projectId: projectId,
          onCallDutyPolicyId: onCallDutyPolicyId,
          onCallDutyPolicyEscalationRuleId: ruleId,
          userId: userOnSchedule,
          onCallDutyPolicyScheduleId: scheduleId,
          endsAt: OneUptimeDate.getCurrentDate(),
        }).catch((error: Error) => {
          logger.error(error, {
            projectId: projectId.toString(),
            userId: userOnSchedule.toString(),
          } as LogAttributes);
        });

        const sendEmailToUserId: ObjectID = userOnSchedule;

        /*
         * They are told they were removed only when nothing on the rule pages
         * them any more (EscalationRuleReach): not while they are named on it,
         * in one of its teams, or on call or next in the rotation in another
         * of its schedules - their time log stays open on those instead. A
         * member of the project is told; someone only invited was told
         * nothing when the schedule was added, and is told nothing now.
         */
        const reach: RuleReach | null | undefined = reachByRule.get(
          EscalationRuleReach.getRuleKey(rule),
        );
        const paths: Array<RulePath> = reach
          ? EscalationRuleReach.getPaths(reach, sendEmailToUserId)
          : [];

        if (paths.length > 0) {
          EscalationRuleReach.keepTimeLogsOpen({
            ...rule,
            userId: sendEmailToUserId,
            paths: paths,
          });

          continue;
        }

        const toldKey: string = `${EscalationRuleReach.getRuleKey(rule)}:${sendEmailToUserId.toString().toLowerCase()}`;

        if (
          told.has(toldKey) ||
          !(
            await EscalationRuleReach.readMembers([
              { projectId: projectId, userId: sendEmailToUserId },
            ])
          ).isMember(projectId, sendEmailToUserId)
        ) {
          continue;
        }

        told.add(toldKey);

        const scheduleName: string =
          deletedItem.onCallDutyPolicySchedule?.name || "No name provided";

        const vars: Dictionary<string> = {
          onCallPolicyName:
            deletedItem.onCallDutyPolicy?.name || "No name provided",
          escalationRuleName:
            deletedItem.onCallDutyPolicyEscalationRule?.name ||
            "No name provided",
          escalationRuleOrder:
            deletedItem.onCallDutyPolicyEscalationRule?.order?.toString() ||
            "No order provided",
          reason: `You have been removed from the on-call policy escalation rule for schedule ${scheduleName}.`,
          onCallPolicyViewLink: (
            await OnCallDutyPolicyService.getOnCallDutyPolicyLinkInDashboard(
              projectId,
              onCallDutyPolicyId,
            )
          ).toString(),
        };

        // Notify the current user about being removed from the schedule.
        const emailMessage: EmailEnvelope = {
          templateType: EmailTemplateType.UserRemovedFromOnCallPolicy,
          vars: vars,
          subject: `You have been removed from the on-call policy ${deletedItem.onCallDutyPolicy?.name} for schedule ${scheduleName}`,
          isSubjectLiteral: true,
        };

        const sms: SMSMessage = {
          message: buildNotificationSms(
            `You have been removed from the on-call policy ${deletedItem.onCallDutyPolicy?.name} for schedule ${scheduleName} and escalation rule ${deletedItem.onCallDutyPolicyEscalationRule?.name} with order ${deletedItem.onCallDutyPolicyEscalationRule?.order}.`,
          ),
        };

        const callMessage: CallRequestMessage = {
          data: [
            {
              sayMessage: `This is a message from OneUptime. You have been removed from the on-call policy ${deletedItem.onCallDutyPolicy?.name} for schedule ${scheduleName} and escalation rule ${deletedItem.onCallDutyPolicyEscalationRule?.name} with order ${deletedItem.onCallDutyPolicyEscalationRule?.order}. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good Bye`,
            },
          ],
        };

        const pushMessage: PushNotificationMessage =
          PushNotificationUtil.createOnCallPolicyRemovedNotification({
            policyName:
              deletedItem.onCallDutyPolicy?.name || "No name provided",
          });

        const eventType: NotificationSettingEventType =
          NotificationSettingEventType.SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY;

        const whatsAppMessage: WhatsAppMessagePayload =
          createWhatsAppMessageFromTemplate({
            eventType,
            templateVariables: {
              on_call_policy_name:
                deletedItem.onCallDutyPolicy?.name || "No name provided",
              schedule_name: scheduleName,
              on_call_context: `schedule ${scheduleName}`,
              policy_link: vars["onCallPolicyViewLink"] || "",
            },
          });

        await UserNotificationSettingService.sendUserNotification({
          userId: sendEmailToUserId,
          projectId: projectId,
          emailEnvelope: emailMessage,
          smsMessage: sms,
          callRequestMessage: callMessage,
          pushNotificationMessage: pushMessage,
          whatsAppMessage,
          eventType,
        });
      }
    });

    return onDelete;
  }
}

export default new Service();

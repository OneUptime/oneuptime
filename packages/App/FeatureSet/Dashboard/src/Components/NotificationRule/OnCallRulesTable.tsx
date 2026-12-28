import {
  isPagedMethod,
  NotificationMethodChoice,
} from "./NotificationMethodChoice";
import {
  isOwnPhonePaged,
  readAllowUnverifiedAdminPhoneNotificationsFor,
} from "./OwnUnverifiedAdminPhones";
import NotificationMethodView, {
  DeletionImpactModal,
} from "../NotificationMethods/NotificationMethod";
import NotifyAfterDropdownOptions from "./NotifyAfterMinutesDropdownOptions";
import {
  ARCHIVED_SEVERITY_RULES_EDIT_NOTE,
  type OnCallRuleSeverity,
  type SeverityForeignKeyColumn,
} from "./OnCallRuleKinds";
import PushNotificationLevelControl, {
  getPushNotificationLevelCardSelectOptions,
} from "./PushNotificationLevelControl";
import PushRepeatControl, {
  PUSH_REPEAT_DROPDOWN_OPTIONS,
} from "./PushRepeatControl";
import UserCall from "Common/Models/DatabaseModels/UserCall";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import UserEmail from "Common/Models/DatabaseModels/UserEmail";
import UserNotificationRule from "Common/Models/DatabaseModels/UserNotificationRule";
import UserPush from "Common/Models/DatabaseModels/UserPush";
import UserSMS from "Common/Models/DatabaseModels/UserSMS";
import UserTelegram from "Common/Models/DatabaseModels/UserTelegram";
import UserSlack from "Common/Models/DatabaseModels/UserSlack";
import UserMicrosoftTeams from "Common/Models/DatabaseModels/UserMicrosoftTeams";
import UserMattermost from "Common/Models/DatabaseModels/UserMattermost";
import UserWebhook from "Common/Models/DatabaseModels/UserWebhook";
import CustomNotificationChannel from "Common/Models/DatabaseModels/CustomNotificationChannel";
import { loadCustomNotificationChannels } from "../../Utils/CustomNotificationChannels";
import { usePushNotificationsTurnedOff } from "../../Utils/PushNotificationsTurnedOff";
import UserWhatsApp from "Common/Models/DatabaseModels/UserWhatsApp";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import {
  ErrorFunction,
  PromiseVoidFunction,
  VoidFunction,
} from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import { NO_NOTIFICATION_REPEAT } from "Common/Types/NotificationRule/NotificationRepeat";
import { getPagingLadderCellKey } from "Common/Types/NotificationRule/PagingLadder";
import NotificationRuleType from "Common/Types/NotificationRule/NotificationRuleType";
import PushNotificationLevel from "Common/Types/NotificationRule/PushNotificationLevel";
import ObjectID from "Common/Types/ObjectID";
import { isMobilePushDeviceType } from "Common/Types/PushNotification/ExpoPushDeviceType";
import { isArchivedValue } from "Common/Utils/ArchivableValues";
import ActionButtonSchema from "Common/UI/Components/ActionButton/ActionButtonSchema";
import ArchivedTag from "Common/UI/Components/ArchivedTag/ArchivedTag";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { joinSentences } from "Common/UI/Components/DeleteConfirmation/DeleteConsequences";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import SelectEntityField from "Common/UI/Types/SelectEntityField";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import NotificationMethodUtil from "Common/UI/Utils/NotificationMethodUtil";
import ProjectUtil from "Common/UI/Utils/Project";
import User from "Common/UI/Utils/User";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getDeleteWhatFailed } from "Common/UI/Utils/DialogWhatFailed";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";

/*
 * Which foreign key on UserNotificationRule each channel corresponds to.
 *
 * The nine columns are mutually exclusive - a rule points at exactly one method
 * - and on the self-serve path NotificationMethodUtil derives the column from
 * the MODEL CLASS of the chosen row. That is not available here: the supplied
 * path never loads a row, it is handed a channel name and an id, so the mapping
 * from the one vocabulary to the other has to be written down. A channel this
 * build does not know is absent from the table rather than defaulted, so it is
 * dropped from the dropdown instead of becoming a rule with no method on it.
 *
 * It is ONE table read in both directions rather than two, because the supplied
 * path needs both: submitting a choice goes methodType -> column, and rendering
 * the method cell goes column -> methodType to find the masked label again. Two
 * tables would let the write and the read drift apart on a channel, and the
 * symptom of that drift is a cell that reads "Email" above a rule which in fact
 * pages a phone - a wrong answer to the exact question this page is opened to
 * settle.
 */
type MethodForeignKeyColumn =
  | "userEmailId"
  | "userSmsId"
  | "userCallId"
  | "userPushId"
  | "userWhatsAppId"
  | "userTelegramId"
  | "userSlackId"
  | "userMicrosoftTeamsId"
  | "userMattermostId"
  | "userWebhookId"
  | "customNotificationChannelId";

interface MethodChannel {
  /* One of the channel names OnCallReadinessService puts on the wire. */
  methodType: string;
  foreignKeyColumn: MethodForeignKeyColumn;
}

const METHOD_CHANNELS: Array<MethodChannel> = [
  { methodType: "Email", foreignKeyColumn: "userEmailId" },
  { methodType: "SMS", foreignKeyColumn: "userSmsId" },
  { methodType: "Call", foreignKeyColumn: "userCallId" },
  { methodType: "Push", foreignKeyColumn: "userPushId" },
  { methodType: "WhatsApp", foreignKeyColumn: "userWhatsAppId" },
  { methodType: "Telegram", foreignKeyColumn: "userTelegramId" },
  { methodType: "Slack", foreignKeyColumn: "userSlackId" },
  { methodType: "Microsoft Teams", foreignKeyColumn: "userMicrosoftTeamsId" },
  { methodType: "Mattermost", foreignKeyColumn: "userMattermostId" },
  { methodType: "Webhook", foreignKeyColumn: "userWebhookId" },
  // A channel readiness lists for the person: everybody's, never owned.
  {
    methodType: "Custom Channel",
    foreignKeyColumn: "customNotificationChannelId",
  },
];

type GetForeignKeyColumn = (
  methodType: string,
) => MethodForeignKeyColumn | undefined;

const getForeignKeyColumn: GetForeignKeyColumn = (
  methodType: string,
): MethodForeignKeyColumn | undefined => {
  return METHOD_CHANNELS.find((channel: MethodChannel): boolean => {
    return channel.methodType === methodType;
  })?.foreignKeyColumn;
};

/*
 * Whether a supplied method may be picked at all.
 *
 * Three ways to say no, and each mirrors something the self-serve path gets from
 * its queries rather than from code. A method a page would not reach is refused
 * because the model reads below keep only verified rows (webhooks have no
 * verification concept and readiness reports them verified, which is the same
 * asymmetry) - and, beside them, a number an administrator added that this
 * server pages before it is verified (isUsableUnverified, #12627), which a page
 * does reach. A method with no id cannot be addressed. An unknown channel has no
 * column to be written to. Any of the three, allowed through, produces a create
 * the server refuses - or worse, a rule with no method that looks saved.
 *
 * It is one predicate rather than two so the list OFFERED and the list ACCEPTED
 * cannot drift apart: a value that is not in the dropdown must not become a rule
 * just because something submitted it.
 *
 * DISPLAY does not use this predicate, and must not. A rule that already points
 * at a since-unverified method is exactly the misconfiguration this page exists
 * to show, so its cell has to name the method even though the dropdown refuses
 * to offer it again.
 */
type IsSelectableMethod = (method: NotificationMethodChoice) => boolean;

const isSelectableMethod: IsSelectableMethod = (
  method: NotificationMethodChoice,
): boolean => {
  return Boolean(
    isPagedMethod(method) &&
      method.methodId &&
      getForeignKeyColumn(method.methodType),
  );
};

/*
 * What an option for a number that is not verified yet, but which this server
 * pages because an administrator added it, says under its name: the words the
 * person's Notification Methods use for the same number, so where it is
 * picked it says plainly that it is unverified (#12627).
 */
const UNVERIFIED_BUT_PAGED_OPTION_DESCRIPTION: string = translationKey(
  "Added by admin · Active (Unverified)",
);

/*
 * Your own options, with those words under a number of yours that waits for
 * its code: the phone rows offered are only those a page reaches
 * (loadOwnNotificationMethods), so an unverified one among them is a number
 * an administrator added that this server pages.
 */
type DescribeOwnUnverifiedPhones = (
  options: Array<DropdownOption>,
  phones: Array<UserSMS | UserCall>,
) => Array<DropdownOption>;

const describeOwnUnverifiedPhones: DescribeOwnUnverifiedPhones = (
  options: Array<DropdownOption>,
  phones: Array<UserSMS | UserCall>,
): Array<DropdownOption> => {
  const unverifiedIds: Set<string> = new Set<string>();

  for (const phone of phones) {
    if (!phone.isVerified && phone.id) {
      unverifiedIds.add(phone.id.toString());
    }
  }

  if (unverifiedIds.size === 0) {
    return options;
  }

  return options.map((option: DropdownOption): DropdownOption => {
    if (!unverifiedIds.has(String(option.value))) {
      return option;
    }

    return {
      ...option,
      description: UNVERIFIED_BUT_PAGED_OPTION_DESCRIPTION,
    };
  });
};

/* The supplied methods as dropdown entries, in the order they were given. */
type GetSuppliedDropdownOptions = (
  methods: Array<NotificationMethodChoice>,
  translator: Translator,
) => Array<DropdownOption>;

const getSuppliedDropdownOptions: GetSuppliedDropdownOptions = (
  methods: Array<NotificationMethodChoice>,
  translator: Translator,
): Array<DropdownOption> => {
  const options: Array<DropdownOption> = [];

  for (const method of methods) {
    if (!isSelectableMethod(method)) {
      continue;
    }

    /*
     * The same `Channel: identifier` shape NotificationMethodUtil.getLabel
     * produces, so the two paths read identically - the only difference a
     * viewer can see is that this one is masked. In the reader's words:
     * "Phone call", never the shared "Call" (#7178), drawn as the other
     * path's are (TRANSLATED_LABEL_OPTION).
     */
    options.push({
      label: NotificationMethodUtil.getMethodLabel(
        translator,
        method.methodType,
        method.maskedIdentifier,
      ),
      value: method.methodId,
      ...NotificationMethodUtil.TRANSLATED_LABEL_OPTION,
      ...(method.isVerified
        ? {}
        : { description: UNVERIFIED_BUT_PAGED_OPTION_DESCRIPTION }),
    });
  }

  return options;
};

/*
 * The method projection for a table that is about SOMEBODY ELSE: the nine
 * foreign keys, and not one column of the seven models behind them.
 *
 * THIS IS A SECOND DOOR INTO THE SAME ROOM, and it is not the one anybody
 * watches. The obvious exposure is a direct read of UserEmail or UserSMS, which
 * `loadOwnNotificationMethods` below is careful never to issue for another user.
 * But a nested relation select on the RULE - `{ userEmail: { email: true } }`,
 * which is exactly what NotificationMethodUtil.getSelectForNotificationMethods
 * returns - reaches the same columns through a table an administrator IS allowed
 * to read, and it is not refused:
 *
 *   - SelectPermission checks the nested key against UserNotificationRule's own
 *     `userEmail` column, whose read list is [Permission.CurrentUser] - and
 *     CurrentUser is auto-granted to EVERY authenticated caller, so it passes.
 *   - QueryPermission.checkRelationQueryPermission then sees
 *     `canReadOnRelationQuery: true` on UserEmail.email and returns early
 *     WITHOUT consulting that model's own read list at all.
 *   - A read of UserNotificationRule is deliberately not row-scoped for an
 *     administrator, which is the entire point of the admin surface.
 *
 * Three permissive steps compose into "an admin may read any member's raw email
 * address and phone number", one card below a readiness panel that took care to
 * mask both. So the supplied path asks only for the ids, which ARE admin
 * readable and carry nothing, and gets its labels from the masked payload.
 */
type GetSuppliedMethodSelect = () => Select<UserNotificationRule>;

const getSuppliedMethodSelect: GetSuppliedMethodSelect =
  (): Select<UserNotificationRule> => {
    const select: Record<string, boolean> = {};

    for (const channel of METHOD_CHANNELS) {
      select[channel.foreignKeyColumn] = true;
    }

    return select as Select<UserNotificationRule>;
  };

/*
 * A rule that names a method we cannot label.
 *
 * The supplied path can only name what readiness told it about, so a rule whose
 * method was deleted, or whose id readiness did not carry, or every rule at all
 * when readiness is simply down, arrives here. Rendering nothing is the one
 * option that is actually wrong: a blank method cell is what an OPT-OUT row
 * looks like, and the two mean opposite things - "deliberately never page me
 * here" against "paged on a device this screen cannot name". An admin who reads
 * the second as the first deletes a working rule.
 */
const UNRESOLVED_METHOD_LABEL: string = translationKey(
  "A notification method is set - its identifier is not shown here",
);

/*
 * The method cell for a table that is about somebody else, resolved from ids.
 *
 * Exactly one of the nine foreign keys is set on a rule, so the first one found
 * is the answer. The id is matched against the masked list REGARDLESS of
 * verification - see `isSelectableMethod` - because a rule pointing at a method
 * that has since become unverified is a real state, and the whole reason an
 * administrator is looking.
 */
type GetSuppliedMethodLabel = (
  methods: Array<NotificationMethodChoice>,
  rule: UserNotificationRule,
  translator: Translator,
) => string;

const getSuppliedMethodLabel: GetSuppliedMethodLabel = (
  methods: Array<NotificationMethodChoice>,
  rule: UserNotificationRule,
  translator: Translator,
): string => {
  for (const channel of METHOD_CHANNELS) {
    const rawValue: unknown = (rule as unknown as Record<string, unknown>)[
      channel.foreignKeyColumn
    ];

    if (!rawValue) {
      continue;
    }

    /*
     * ObjectID's constructor already understands all three shapes this value
     * arrives in - a hydrated ObjectID, a bare uuid string, and the
     * `{ _type, value }` JSON an un-hydrated row carries - so the comparison
     * below is between two plain strings whatever the table handed over.
     */
    const methodId: string = new ObjectID(rawValue as string).toString();

    if (!methodId) {
      continue;
    }

    const method: NotificationMethodChoice | undefined = methods.find(
      (candidate: NotificationMethodChoice): boolean => {
        return candidate.methodId === methodId;
      },
    );

    if (method && method.maskedIdentifier) {
      return NotificationMethodUtil.getMethodLabel(
        translator,
        method.methodType,
        method.maskedIdentifier,
      );
    }

    /*
     * Matched, but readiness carried no masked identifier for it. The CHANNEL is
     * still known - from the column the id was found in, not from the payload -
     * and naming it carries no identifier at all: "Telegram" says which kind of
     * device is meant to ring without saying which account it is.
     */
    if (method) {
      return NotificationMethodUtil.getMethodName(
        translator,
        channel.methodType,
      );
    }

    return UNRESOLVED_METHOD_LABEL;
  }

  return "";
};

export interface ComponentProps {
  /* Which severity model to enumerate: one table is rendered per row. */
  severityModelType: { new (): OnCallRuleSeverity };

  /* Which UserNotificationRule column the severity id is read from/written to. */
  severityForeignKeyColumn: SeverityForeignKeyColumn;

  /* The rule type every table on this page filters on and creates with. */
  ruleType: NotificationRuleType;

  /*
   * Namespace for the per-table stored preferences. The component appends the
   * rule type and the severity id to this, which is what keeps the rendered
   * tables from clobbering each other; the caller only has to make the PREFIX
   * unique across the surfaces that can be mounted on one route (self-serve
   * settings vs. an admin viewing somebody else's rules).
   */
  userPreferencesKeyPrefix: string;

  /*
   * What every card on the table is for, already translated. A card's title
   * is the severity itself (its colour and the name the project gave it), so
   * all the words are here.
   */
  cardDescription: string;

  /*
   * What the card of an archived severity says instead, already translated:
   * how the records that keep it still notify by its rules. The card adds,
   * where the rules can be changed, that they can be changed or removed but
   * not added to (ARCHIVED_SEVERITY_RULES_EDIT_NOTE). The card description
   * when left out.
   */
  archivedCardDescription?: string | undefined;

  /*
   * Whose rules and whose notification methods these are. Defaults to the
   * signed-in user, which is every self-serve settings page. The admin surface
   * passes somebody else's id.
   */
  userId?: ObjectID | undefined;

  /*
   * The methods this table may name, for a table that is about SOMEBODY ELSE.
   * Required in that case; ignored when the table is about the signed-in user,
   * who is served by the reads in `init` below.
   *
   * It feeds BOTH surfaces that speak about a method: the "Notification Method"
   * dropdown on the create form, and the "Notification Method" cell on every
   * listed rule. The cell is the one that is easy to forget, because it does not
   * look like it fetches anything - and it is the one that leaked.
   *
   * WHY THE TWO PATHS DIFFER, since the asymmetry looks arbitrary until you know
   * what is on the other side of it.
   *
   * A notification method row is not just an addressable id. UserEmail holds the
   * address, UserSMS/UserCall/UserWhatsApp the phone number, UserTelegram the
   * chat id, UserPush the device token, UserWebhook the url — which for a
   * Slack/Discord/Teams hook is a bearer credential — and most of them a
   * verification code. All seven models are therefore scoped to their owner:
   * only the person who holds the device may read the row. That scope was
   * widened once, so that an administrator could populate this dropdown for a
   * colleague, and every attempt to contain what it exposed failed - a
   * column-level guard cannot see nested relation selects, cannot see `query`,
   * and cannot see columns injected after it has run. The scope is back, and
   * with it the exposure is not "guarded" but impossible.
   *
   * So the administrator's view of a method is built from something that was
   * masked server-side by the one component that can mask it: the readiness
   * payload the admin surface already fetches, which carries `methodId`
   * alongside a masked identifier for exactly this. The admin picks
   * "SMS: +1 ••• ••• 4821", the form submits `userSmsId`, and the number itself
   * never reaches the browser. The listed rules are labelled the same way, by
   * matching each rule's foreign key back onto that same masked list.
   *
   * Note that "read a method model" covers more than ModelAPI.getList over the
   * seven models. A nested relation select on the RULE reaches the same columns
   * through a table an administrator may read, and is not refused - the essay on
   * `getSuppliedMethodSelect` sets out the three permissive steps that compose
   * into that. Both doors are shut by the same `isViewerTheOwner` switch.
   *
   * The self-serve path is left exactly as it was because it is not the same
   * question: your own On-Call Rules page is a person reading their own rows,
   * the unmasked labels are theirs, and readiness is not fetched there at all.
   */
  notificationMethods?: Array<NotificationMethodChoice> | undefined;

  /*
   * Whether the viewer may change these rules: it drives create, delete AND the
   * row editor together, because all three are the same question ("may this
   * person rewrite how somebody gets paged?") and the server answers it the
   * same way for all three.
   *
   * It is a convenience, never a gate: POST, PUT and DELETE on
   * /api/user-notification-rule stay reachable with any member session, so the
   * server-side permission check is the real boundary and this only decides
   * whether we draw buttons the viewer would be refused for anyway.
   */
  isEditable?: boolean | undefined;

  /*
   * The display name of the person these rules belong to, passed ONLY when that
   * is somebody other than the viewer.
   *
   * It exists because every word in this component was written in the first
   * person for the self-serve settings pages - "Notify me after", "How do you
   * want to be notified?" - and an administrator repairing a colleague's paging
   * reads all of it as being about themselves. The page-level "you are editing
   * on behalf of Jane" banner does not help at the one moment that matters:
   * it is behind the modal, so the context disappears exactly when the write is
   * about to happen. Naming the person inside the modal - in its title, in its
   * field labels and on the button that opened it - is the only placement the
   * reader cannot scroll away from.
   */
  onBehalfOfName?: string | undefined;

  noItemsMessage?: string | undefined;

  /*
   * The cards that differ from the person's ladder (How to Reach Me), by
   * getPagingLadderCellKey: each is marked on its title, beside its
   * severity. Left out, no card is marked.
   */
  differingCellKeys?: ReadonlySet<string> | undefined;

  /*
   * Called once a rule on any card was added, changed or removed, so the
   * ladder above the cards reads them again.
   */
  onRulesChanged?: (() => void) | undefined;
}

// The mark on a card that differs from the person's ladder.
export const DIFFERS_FROM_LADDER_TAG: string = translationKey(
  "Differs from the ladder",
);

/*
 * What a severity with no rule says on your own page: the card's title and
 * the tab above already say which severity and which kind. An admin's view
 * of a member passes its own message, which can say what the project's
 * fallback does with a missing rule.
 */
const DEFAULT_NO_ITEMS_MESSAGE: string = translationKey(
  "No rule for this severity yet. Add one to choose how you are notified.",
);

/*
 * What an opt-out row is, said in the one cell where its absence of a method
 * would otherwise be indistinguishable from a broken row.
 *
 * An opt-out rule carries a rule type and a severity and no notification method
 * at all - the absence is the point, it is how "deliberately do not page me
 * here" is written down. Rendered through the method cell, that absence became
 * an empty cell and nothing else, and a reader looking at a blank in a table
 * full of "Email: j@example.com" concludes the row is corrupt and deletes it -
 * which silently re-enables paging the owner had asked to stop.
 */
const OPT_OUT_LABEL: string = translationKey(
  "Muted - notifications turned off for this rule",
);

/*
 * A card's title: the severity, as the project named and coloured it.
 *
 * Not a sentence around the name. A project's severities are often named
 * after the kind of thing they rate ("Critical Incident" is every new
 * project's first), so "<severity> incidents" would read "Critical Incident
 * incidents"; the tab above already says which kind the cards are for, and
 * each card's description says the rest. The name is the project's own word,
 * shown as written rather than looked up as something to translate - and
 * read the way it is written (IsolatedText): "[DONOTUSE] Very critical" on
 * a Persian page keeps its bracket at its start.
 */
const SeverityCardTitle: FunctionComponent<{
  severity: OnCallRuleSeverity;
  differsFromLadder?: boolean | undefined;
}> = (props: {
  severity: OnCallRuleSeverity;
  differsFromLadder?: boolean | undefined;
}): ReactElement => {
  const color: string | undefined = props.severity.color?.toString();

  return (
    <span
      className="inline-flex flex-wrap items-center gap-2"
      data-testid="on-call-rules-severity-title"
    >
      {color ? (
        <span
          aria-hidden="true"
          className="h-3 w-3 flex-shrink-0 rounded-full"
          style={{ backgroundColor: color }}
        ></span>
      ) : (
        <></>
      )}
      <IsolatedText text={props.severity.name || ""} />
      {/* Nobody picks it again; the rules it has still notify. */}
      {isArchivedValue(props.severity) ? <ArchivedTag /> : <></>}
      {/* How to Reach Me: this card pages otherwise than the ladder. */}
      {props.differsFromLadder ? (
        <Pill
          dataTestId="on-call-rules-differs-tag"
          text={DIFFERS_FROM_LADDER_TAG}
          tone={PillTone.Warning}
          isDotHidden={true}
          className="flex-none"
        />
      ) : (
        <></>
      )}
    </span>
  );
};

/*
 * The severities a tab draws a card for, in the order the project ranks
 * them, the archived ones after the rest. An archived severity is drawn only
 * while the person has rules for it (`hasRules`): those still notify them
 * for the records that keep it, and can be changed or removed - but nobody
 * picks an archived severity again, so an archived one they have no rules
 * for has nothing to show or change.
 */
export const getSeveritiesToDraw: (data: {
  severities: Array<OnCallRuleSeverity>;
  hasRules: (severity: OnCallRuleSeverity) => boolean;
}) => Array<OnCallRuleSeverity> = (data: {
  severities: Array<OnCallRuleSeverity>;
  hasRules: (severity: OnCallRuleSeverity) => boolean;
}): Array<OnCallRuleSeverity> => {
  const live: Array<OnCallRuleSeverity> = data.severities.filter(
    (severity: OnCallRuleSeverity): boolean => {
      return !isArchivedValue(severity);
    },
  );

  const archived: Array<OnCallRuleSeverity> = data.severities.filter(
    (severity: OnCallRuleSeverity): boolean => {
      return isArchivedValue(severity) && data.hasRules(severity);
    },
  );

  return [...live, ...archived];
};

/*
 * The on-call notification rules for ONE kind of rule (incident, incident
 * episode, alert or alert episode): a card per severity band.
 *
 * This was four ~370-line pages that were ~95% identical and had already
 * drifted apart: two of them still carried a commented-out block for rule
 * types the other two had dropped. Every one of them fetched the same seven
 * notification-method models the same way, built the same dropdown, and
 * rendered the same two columns. It is drawn by OnCallRulesTabs, one tab per
 * kind, on your own On-Call Rules page and on an admin's view of somebody
 * else's.
 */
const OnCallRulesTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [severities, setSeverities] = useState<Array<OnCallRuleSeverity>>([]);
  const [userEmails, setUserEmails] = useState<Array<UserEmail>>([]);
  const [userSMSs, setUserSMSs] = useState<Array<UserSMS>>([]);
  const [userWhatsApps, setUserWhatsApps] = useState<Array<UserWhatsApp>>([]);
  const [userTelegrams, setUserTelegrams] = useState<Array<UserTelegram>>([]);
  const [userSlacks, setUserSlacks] = useState<Array<UserSlack>>([]);
  const [userMicrosoftTeamsAccounts, setUserMicrosoftTeamsAccounts] = useState<
    Array<UserMicrosoftTeams>
  >([]);
  const [userMattermostAccounts, setUserMattermostAccounts] = useState<
    Array<UserMattermost>
  >([]);
  const [userWebhooks, setUserWebhooks] = useState<Array<UserWebhook>>([]);
  const [userCalls, setUserCalls] = useState<Array<UserCall>>([]);
  const [userPush, setUserPush] = useState<Array<UserPush>>([]);
  const [customNotificationChannels, setCustomNotificationChannels] = useState<
    Array<CustomNotificationChannel>
  >([]);

  /*
   * No push device is offered for a rule while the server has push turned
   * off (PushNotificationsTurnedOff): nothing would be pushed to it. The
   * rules already pointed at one still show it, by its name.
   */
  const isPushTurnedOff: boolean = usePushNotificationsTurnedOff() === true;
  const offeredUserPush: Array<UserPush> = isPushTurnedOff ? [] : userPush;

  const isEditable: boolean = props.isEditable ?? true;

  /*
   * Resolved once per render rather than at each call site, so that "which user
   * is this page about?" has exactly one answer and the rule query, the method
   * lookups and the created row can never disagree about it.
   */
  const targetUserId: ObjectID | null = props.userId || User.getUserId();

  /*
   * The single condition that decides where the method dropdown comes from, and
   * it governs BOTH the fetch and the source so the two can never disagree.
   *
   * "The rules on screen belong to the person looking at them" is exactly the
   * predicate the seven method models enforce server-side, so this is not a
   * guess about permissions - it is the same fact, asked in advance. When it
   * holds, the reads below are a person reading their own rows and are answered.
   * When it does not, they are refused, so they are not issued at all and the
   * dropdown is whatever the caller handed over.
   *
   * Deriving it from the resolved target rather than from the presence of the
   * prop matters on the admin page: readiness is fetched asynchronously and can
   * fail outright, so `notificationMethods` is legitimately absent on the first
   * render and possibly forever. Falling back to "then fetch them yourself"
   * would fire seven requests that 4xx, and this component turns a failed fetch
   * into a full-card error - taking away the rule repair the admin page exists
   * to offer, because a DIFFERENT read failed.
   */
  const isViewerTheOwner: boolean =
    !props.userId || props.userId.toString() === User.getUserId()?.toString();

  const notificationMethodsDropdownOptions: Array<DropdownOption> =
    isViewerTheOwner
      ? describeOwnUnverifiedPhones(
          NotificationMethodUtil.getDropdownOptions(
            {
              userCalls: userCalls,
              userEmails: userEmails,
              userSMSs: userSMSs,
              userPush: offeredUserPush,
              userWhatsApps: userWhatsApps,
              userTelegrams: userTelegrams,
              userSlacks: userSlacks,
              userMicrosoftTeamsAccounts: userMicrosoftTeamsAccounts,
              userMattermostAccounts: userMattermostAccounts,
              userWebhooks: userWebhooks,
              customNotificationChannels: customNotificationChannels,
            },
            translator,
          ),
          [...userSMSs, ...userCalls],
        )
      : getSuppliedDropdownOptions(
          (props.notificationMethods || []).filter(
            (method: NotificationMethodChoice): boolean => {
              return !isPushTurnedOff || method.methodType !== "Push";
            },
          ),
          translator,
        );

  /*
   * Maps the id the dropdown submitted back onto one of the rule's seven method
   * foreign keys, by whichever route built that dropdown.
   *
   * Both branches fail the same way on an id that matches nothing: the rule is
   * left with no method at all and the server refuses the create. That is the
   * right failure - the alternative is guessing which column an unrecognised id
   * belongs in, and a rule pointed at the wrong method pages the wrong device
   * without ever erroring.
   */
  type ApplySelectedMethod = (
    rule: UserNotificationRule,
    selectedValue: unknown,
  ) => void;

  const applySelectedMethod: ApplySelectedMethod = (
    rule: UserNotificationRule,
    selectedValue: unknown,
  ): void => {
    if (isViewerTheOwner) {
      NotificationMethodUtil.setSelectedMethodOnRule(rule, selectedValue, {
        userCalls: userCalls,
        userEmails: userEmails,
        userSMSs: userSMSs,
        userPush: offeredUserPush,
        userWhatsApps: userWhatsApps,
        userTelegrams: userTelegrams,
        userSlacks: userSlacks,
        userMicrosoftTeamsAccounts: userMicrosoftTeamsAccounts,
        userMattermostAccounts: userMattermostAccounts,
        userWebhooks: userWebhooks,
        customNotificationChannels: customNotificationChannels,
      });

      return;
    }

    if (!selectedValue) {
      return;
    }

    const selectedId: string = selectedValue.toString();

    const selectedMethod: NotificationMethodChoice | undefined = (
      props.notificationMethods || []
    ).find((method: NotificationMethodChoice): boolean => {
      return (
        method.methodId === selectedId &&
        isSelectableMethod(method) &&
        // What the dropdown does not offer, it does not take.
        (!isPushTurnedOff || method.methodType !== "Push")
      );
    });

    if (!selectedMethod) {
      return;
    }

    const foreignKeyColumn: MethodForeignKeyColumn | undefined =
      getForeignKeyColumn(selectedMethod.methodType);

    if (!foreignKeyColumn) {
      return;
    }

    /*
     * All seven keys are `ObjectID | undefined`, so writing through the union of
     * their names is the same assignment the seven hand-written setters made -
     * with the column name coming from the one table the read side also uses.
     */
    rule[foreignKeyColumn] = new ObjectID(selectedId);
  };

  /*
   * The modal's own on-behalf-of context, and the only copy in this component
   * that changes with who is looking.
   *
   * `singularName` is what ModelTable puts in the create button, the modal
   * title, the delete confirmation and the bulk labels, so setting it once
   * carries the name to every one of those without a prop per surface. On
   * your own page it stays undefined and the model's own "Notification Rule"
   * is used.
   */
  const ruleSingularName: string | undefined = props.onBehalfOfName
    ? translator.translateTemplate("Notification Rule for {{name}}", {
        name: props.onBehalfOfName,
      })
    : undefined;

  const notifyAfterFieldTitle: string = props.onBehalfOfName
    ? translator.translateTemplate("Notify {{name}} after", {
        name: props.onBehalfOfName,
      })
    : translator.translateTemplate("Notify me after");

  const notificationMethodFieldDescription: string = props.onBehalfOfName
    ? translator.translateTemplate("How should {{name}} be notified?", {
        name: props.onBehalfOfName,
      })
    : translator.translateTemplate("How do you want to be notified?");

  /*
   * ==========================================================================
   * DELETE GUARD
   * ==========================================================================
   *
   * Deleting a notification rule is the delete that quietly removes coverage. A
   * row here reads "Email: jane@example.com / after 5 minutes" and says nothing
   * about whether it is the LAST rule standing for this severity - and the
   * stock ModelTable confirmation cannot say either, because its description is
   * a fixed string ("Are you sure you want to delete this...?") with nowhere to
   * put a number.
   *
   * So the table's built-in delete is turned off (`isDeleteable={false}`) and
   * the Delete action is supplied here instead, opening DeletionImpactModal -
   * the same confirmation the notification method tables use, so somebody
   * tidying their settings meets one account of what a delete costs rather than
   * two that disagree. The modal counts across ALL of this user's rules in the
   * project rather than the table the row happens to sit in, which is why one
   * copy of it here serves every severity band on the page.
   *
   * IT DOES NOT BLOCK. Deleting your own notification rule is your call. The
   * only thing being changed is that you make it knowing whether anything is
   * still going to page you for that severity, and whether anyone is relying on
   * you answering.
   *
   * THIS LIVES HERE, IN THE SHARED COMPONENT, and not on the pages that draw
   * it. They are calls into this file (one per tab), so a guard left behind in
   * them would be a guard nothing runs - Delete buttons back on the generic
   * "are you sure", with the counts silently gone.
   */
  const [ruleToDelete, setRuleToDelete] = useState<UserNotificationRule | null>(
    null,
  );
  const [isDeletingRule, setIsDeletingRule] = useState<boolean>(false);
  const [deleteError, setDeleteError] = useState<string>("");
  const [refreshToggle, setRefreshToggle] = useState<string>(
    OneUptimeDate.getCurrentDate().toString(),
  );

  /*
   * Whether a delete on this table goes through the impact modal at all, and
   * the one place the answer is "only for the person whose rules these are".
   *
   * The modal is not a rendering of numbers this component already holds: it
   * loads them, and the load is `useNotificationRuleImpactData` ->
   * `getSelectForRuleImpact()`, which is the shared method select with `_id`
   * added to every relation - `{ userEmail: { email: true, _id: true } }` and
   * the six others. That is precisely the nested relation select the essay on
   * `getSuppliedMethodSelect` above is about: it is NOT refused for an
   * administrator, and mounting it here for somebody else's rules would hand
   * that administrator the raw email addresses and phone numbers this component
   * goes to some trouble never to fetch - through the delete confirmation,
   * which does not look like a read at all.
   *
   * So for a table about somebody else the built-in delete stays, with its
   * generic confirmation. That is a weaker warning, and it is the same warning
   * that surface has always had; it is not a Phase 4 regression, because the
   * impact modal never covered an admin editing a colleague's rules. Giving it
   * the counts too means teaching the loader to fetch coverage WITHOUT the
   * method identifiers - the rule-deletion copy needs only rule type, severity
   * and isOptOut, never a method label - which is a change to
   * NotificationMethod.tsx rather than a prop that can be passed from here.
   */
  const isDeleteGuarded: boolean = isViewerTheOwner;

  /*
   * The same gate BaseModelTable puts on its own delete action, and `isEditable`
   * on top of it. Replacing that action with one of ours would otherwise hand a
   * Delete button to a read-only member, who would then meet the refusal only
   * after confirming it.
   */
  const canDeleteRules: boolean =
    isEditable &&
    Boolean(
      PermissionGate.check(new UserNotificationRule(), ModelAction.Delete)
        .isAllowed || User.isMasterAdmin(),
    );

  type DeleteRuleFunction = (rule: UserNotificationRule) => Promise<void>;

  const deleteRule: DeleteRuleFunction = async (
    rule: UserNotificationRule,
  ): Promise<void> => {
    if (!rule.id) {
      return;
    }

    setIsDeletingRule(true);

    try {
      await ModelAPI.deleteItem<UserNotificationRule>({
        modelType: UserNotificationRule,
        id: rule.id,
      });

      /*
       * Every table on the page is refetched rather than only the one the row
       * sat in. A rule belongs to exactly one of them, but one shared toggle is
       * cheaper than threading a per-severity one and cannot leave a deleted
       * row on screen.
       */
      setRefreshToggle(OneUptimeDate.getCurrentDate().toString());
      props.onRulesChanged?.();
    } catch (err) {
      setDeleteError(API.getFriendlyMessage(err));
    }

    setRuleToDelete(null);
    setIsDeletingRule(false);
  };

  /*
   * The Delete action that stands in for the built-in one, and nothing at all
   * when this table is not the guarded path or the viewer may not delete.
   */
  const deleteActionButtons: Array<ActionButtonSchema<UserNotificationRule>> =
    isDeleteGuarded && canDeleteRules
      ? [
          {
            title: "Delete",
            icon: IconProp.Trash,
            buttonStyleType: ButtonStyleType.DANGER_OUTLINE,
            onClick: (
              item: UserNotificationRule,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ): void => {
              try {
                setDeleteError("");
                setRuleToDelete(item);
                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
        ]
      : [];

  /*
   * ==========================================================================
   * PUSH NOTIFICATION LEVEL
   * ==========================================================================
   *
   * Every rule that pages a phone says how its push sounds: Critical rings
   * through silent mode and Do Not Disturb, Standard follows the phone's own
   * settings. That is what lets a responder be woken for a Sev 1 and not for
   * a Sev 4 - the device's Critical On-Call Alerts switch in the mobile app is
   * one answer for every page, and these cards are one per severity.
   *
   * It is chosen on the form that adds a push rule, and changed on the rule's
   * row: a pill that names the level and opens a menu of the two. Not on the
   * edit form, which cannot tell a push rule from any other - it loads only
   * the columns its fields write, and the method is not one of them (see the
   * note on `formFields` below for why the method stays off that form).
   */

  /*
   * The phone the create form's method dropdown has picked, if it picked one
   * the level means something on. A browser is a push device too, but no
   * browser can ring through a silenced phone, so the choice is not offered
   * for one. For somebody else's rules the device type is not known - the
   * masked methods carry only "Push" - so every push method is offered it.
   */
  type IsPushMethodWithLevel = (selectedValue: unknown) => boolean;

  const isPushMethodWithLevel: IsPushMethodWithLevel = (
    selectedValue: unknown,
  ): boolean => {
    if (!selectedValue) {
      return false;
    }

    const selectedId: string = selectedValue.toString();

    if (isViewerTheOwner) {
      return userPush.some((device: UserPush): boolean => {
        return (
          device.id?.toString() === selectedId &&
          isMobilePushDeviceType(device.deviceType)
        );
      });
    }

    return (props.notificationMethods || []).some(
      (method: NotificationMethodChoice): boolean => {
        return method.methodId === selectedId && method.methodType === "Push";
      },
    );
  };

  /*
   * A push method of any kind - a browser included - which is what repeating
   * until acknowledged applies to: a page sent again to a browser still
   * reaches somebody at their desk. For somebody else's rules, any "Push".
   */
  type IsPushMethod = (selectedValue: unknown) => boolean;

  const isPushMethod: IsPushMethod = (selectedValue: unknown): boolean => {
    if (!selectedValue) {
      return false;
    }

    const selectedId: string = selectedValue.toString();

    if (isViewerTheOwner) {
      return userPush.some((device: UserPush): boolean => {
        return device.id?.toString() === selectedId;
      });
    }

    return (props.notificationMethods || []).some(
      (method: NotificationMethodChoice): boolean => {
        return method.methodId === selectedId && method.methodType === "Push";
      },
    );
  };

  /*
   * The same gate as the row editor's, on the same question: may this viewer
   * rewrite how somebody gets paged? A viewer who may not still sees the
   * level and the repeat - the pills are drawn without their menus.
   */
  const canChangeRules: boolean =
    isEditable &&
    Boolean(
      PermissionGate.check(new UserNotificationRule(), ModelAction.Update)
        .isAllowed || User.isMasterAdmin(),
    );

  // Saves one of a push rule's settings from its row: only what changed.
  type UpdatePushRule = (
    rule: UserNotificationRule,
    data:
      | { pushNotificationLevel: PushNotificationLevel }
      | { repeatEveryMinutes: number },
  ) => Promise<void>;

  const updatePushRule: UpdatePushRule = async (
    rule: UserNotificationRule,
    data:
      | { pushNotificationLevel: PushNotificationLevel }
      | { repeatEveryMinutes: number },
  ): Promise<void> => {
    if (!rule.id) {
      throw new Error(
        translator.translateText(
          "This rule cannot be changed until the page is reloaded.",
        ),
      );
    }

    await ModelAPI.updateById<UserNotificationRule>({
      modelType: UserNotificationRule,
      id: rule.id,
      data: data,
    });

    props.onRulesChanged?.();
  };

  /*
   * The controls under a push rule's method, or nothing for a rule that pages
   * anything else: how the push sounds (phones only) and how often it repeats
   * until acknowledged (any push device).
   *
   * On your own page the rule's phone is one of the devices loaded above, so
   * the level can also say when the phone has not turned critical alerts on -
   * the one case where "Critical alert" on the row would not be true on the
   * night. A browser has no level, but can repeat. A phone missing from that
   * list (no longer verified) still gets both: the rule still names it.
   */
  type GetPushControlsElement = (
    rule: UserNotificationRule,
  ) => ReactElement | null;

  const getPushControlsElement: GetPushControlsElement = (
    rule: UserNotificationRule,
  ): ReactElement | null => {
    const rawUserPushId: unknown = rule["userPushId"];

    if (!rawUserPushId) {
      return null;
    }

    const userPushId: string = new ObjectID(rawUserPushId as string).toString();

    let hasLevel: boolean = true;
    let isDeviceCriticalAlertEnabled: boolean | undefined = undefined;

    if (isViewerTheOwner) {
      const device: UserPush | undefined = userPush.find(
        (candidate: UserPush): boolean => {
          return candidate.id?.toString() === userPushId;
        },
      );

      if (device && !isMobilePushDeviceType(device.deviceType)) {
        hasLevel = false;
      }

      if (device && hasLevel) {
        isDeviceCriticalAlertEnabled = Boolean(device.isCriticalAlertEnabled);
      }
    }

    return (
      <div
        className="mt-1.5 flex flex-wrap items-start gap-x-2 gap-y-1"
        data-testid="push-rule-controls"
      >
        {hasLevel ? (
          <PushNotificationLevelControl
            level={rule["pushNotificationLevel"] as string | undefined}
            isEditable={canChangeRules}
            isDeviceCriticalAlertEnabled={isDeviceCriticalAlertEnabled}
            onChange={(level: PushNotificationLevel): Promise<void> => {
              return updatePushRule(rule, { pushNotificationLevel: level });
            }}
          />
        ) : (
          <></>
        )}
        <PushRepeatControl
          repeatEveryMinutes={rule["repeatEveryMinutes"] as number | undefined}
          isEditable={canChangeRules}
          onChange={(repeatEveryMinutes: number): Promise<void> => {
            return updatePushRule(rule, {
              repeatEveryMinutes: repeatEveryMinutes,
            });
          }}
        />
      </div>
    );
  };

  // The "Notification Method" cell's method, without the push level under it.
  type GetMethodElement = (rule: UserNotificationRule) => ReactElement;

  const getMethodElement: GetMethodElement = (
    item: UserNotificationRule,
  ): ReactElement => {
    /*
     * An opt-out row has no method by design, so the default cell
     * renders empty - identical to a rule whose method relation
     * failed to load, and identical to nothing at all. Labelling it
     * is what stops "this row looks broken, delete it" from silently
     * turning somebody's paging back on.
     */
    if (item["isOptOut"]) {
      return (
        <p className="text-gray-500 italic">
          {translator.translateText(OPT_OUT_LABEL)}
        </p>
      );
    }

    /*
     * The owner reads their own identifiers unmasked, out of the
     * relations selected above - unchanged, and your own On-Call
     * Rules page is the whole reason it stays that way.
     */
    if (isViewerTheOwner) {
      return (
        <NotificationMethodView item={item} modelType={UserNotificationRule} />
      );
    }

    const suppliedLabel: string = getSuppliedMethodLabel(
      props.notificationMethods || [],
      item,
      translator,
    );

    /*
     * No method column set at all, and not an opt-out either. The
     * owner path renders an empty cell for the same row, so this
     * does too rather than inventing a state the other path does
     * not have.
     */
    if (!suppliedLabel) {
      return <></>;
    }

    if (suppliedLabel === UNRESOLVED_METHOD_LABEL) {
      return (
        <p className="text-gray-500 italic">
          {translator.translateText(suppliedLabel)}
        </p>
      );
    }

    return <p>{suppliedLabel}</p>;
  };

  /*
   * What the table asks the server for in order to render the method cell, and
   * the second place `isViewerTheOwner` decides between reading the methods and
   * being handed them.
   *
   * Resolved ONCE and used for both `selectMoreFields` and the method column's
   * `field`, because ModelTable unions the two into the projection it sends: a
   * fix applied to only one of them still puts the relation on the wire, and the
   * one that is easy to overlook is the column, which does not look like a
   * request at all. See `getSuppliedMethodSelect` for why the nested relation
   * select is not merely redundant here but is itself the exposure.
   */
  const methodProjection: Select<UserNotificationRule> = isViewerTheOwner
    ? NotificationMethodUtil.getSelectForNotificationMethods<UserNotificationRule>()
    : getSuppliedMethodSelect();

  /*
   * The two places the severity foreign key is used - reading the rules back and
   * stamping a new one - are both funnelled through these, so the column name
   * is spelled out once per direction. A mismatch between the filter and the
   * write is invisible at runtime: the table would just list every severity's
   * rules while creating rules nobody's table shows.
   */
  type GetSeverityFilter = (
    severityId: ObjectID | undefined,
  ) => Query<UserNotificationRule>;

  const getSeverityFilter: GetSeverityFilter = (
    severityId: ObjectID | undefined,
  ): Query<UserNotificationRule> => {
    if (props.severityForeignKeyColumn === "incidentSeverityId") {
      return { incidentSeverityId: severityId };
    }

    return { alertSeverityId: severityId };
  };

  type SetSeverityOnRule = (
    rule: UserNotificationRule,
    severityId: ObjectID,
  ) => void;

  const setSeverityOnRule: SetSeverityOnRule = (
    rule: UserNotificationRule,
    severityId: ObjectID,
  ): void => {
    if (props.severityForeignKeyColumn === "incidentSeverityId") {
      rule.incidentSeverityId = severityId;
      return;
    }

    rule.alertSeverityId = severityId;
  };

  type GetTableFunction = (severity: OnCallRuleSeverity) => ReactElement;

  const getModelTable: GetTableFunction = (
    severity: OnCallRuleSeverity,
  ): ReactElement => {
    const severityName: string = severity.name || "";

    const ruleQuery: Query<UserNotificationRule> = {
      projectId: ProjectUtil.getCurrentProjectId()!,
      userId: targetUserId!,
      ruleType: props.ruleType,
      ...getSeverityFilter(severity.id || undefined),
    };

    return (
      <ModelTable<UserNotificationRule>
        modelType={UserNotificationRule}
        /*
         * One of these tables is rendered per severity, so the severity has to
         * be part of the key: it namespaces both the stored page-size
         * preference and this table's slice of the URL state. Without it every
         * table on the page would share one namespace and paging one would
         * repaginate the rest.
         */
        userPreferencesKey={`${props.userPreferencesKeyPrefix}-${props.ruleType}${
          severity.id ? `-${severity.id.toString()}` : ""
        }`}
        query={ruleQuery}
        onBeforeCreate={(
          model: UserNotificationRule,
          miscDataProps: JSONObject,
        ): Promise<UserNotificationRule> => {
          model.projectId = ProjectUtil.getCurrentProjectId()!;

          /*
           * The owner is stamped from the same resolved id the table filters
           * on, so a rule can never be created into a table that would not
           * then show it. The server re-derives ownership regardless - this is
           * the form's half of that, not the enforcement.
           */
          if (targetUserId) {
            model.userId = targetUserId;
          }

          model.ruleType = props.ruleType;

          if (severity.id) {
            setSeverityOnRule(model, severity.id);
          }

          applySelectedMethod(model, miscDataProps["notificationMethod"]);

          /*
           * Repeating is for push rules, and its field is shown only for one.
           * An interval picked for a push device is still sent after the
           * method is changed to something else - the form sends a hidden
           * field's value too - and the server refuses a repeating rule that
           * pages anything but a push device, in words about a field the
           * form no longer shows.
           */
          if (!isPushMethod(miscDataProps["notificationMethod"])) {
            model.repeatEveryMinutes = NO_NOTIFICATION_REPEAT;
          }

          return Promise.resolve(model);
        }}
        onCreateSuccess={(
          item: UserNotificationRule,
        ): Promise<UserNotificationRule> => {
          // Added or edited: the ladder above reads the cards again.
          props.onRulesChanged?.();
          return Promise.resolve(item);
        }}
        onItemDeleted={() => {
          props.onRulesChanged?.();
        }}
        sortOrder={SortOrder.Ascending}
        sortBy="notifyAfterMinutes"
        createVerb={"Add"}
        id="notification-rules"
        name={`User Settings > Notification Rules > ${
          severityName || props.ruleType
        }`}
        singularName={ruleSingularName}
        refreshToggle={refreshToggle}
        /*
         * Off wherever the impact modal is the delete, and replaced by the
         * action button below. See the DELETE GUARD note above: the built-in
         * confirmation takes a fixed description and so cannot say what this
         * particular delete costs, and `isDeleteable={true}` next to an impact
         * modal nobody opens is exactly the failure this replaces.
         */
        isDeleteable={isDeleteGuarded ? false : isEditable}
        actionButtons={deleteActionButtons}
        /*
         * The row editor, on at last.
         *
         * This was hardcoded false, which made the whole edit capability inert:
         * no PATCH was ever issued from this table, so opening
         * `notifyAfterMinutes` to update on the model bought nothing a user
         * could reach. The delay is the single most common repair on this
         * screen - "you are first in the escalation policy but your first rule
         * waits thirty minutes" - and doing it by deleting the rule and adding
         * it back is both tedious and a window during which the person is not
         * paged at all.
         */
        isEditable={isEditable}
        /*
         * Nobody picks an archived severity again - the server refuses a new
         * rule for one - so its card offers no Add; its rules can still be
         * changed and removed.
         */
        isCreateable={isEditable && !isArchivedValue(severity)}
        cardProps={{
          title: (
            <SeverityCardTitle
              severity={severity}
              differsFromLadder={Boolean(
                severity.id &&
                  props.differingCellKeys?.has(
                    getPagingLadderCellKey({
                      ruleType: props.ruleType,
                      severityId: severity.id.toString(),
                    }),
                  ),
              )}
            />
          ),
          /*
           * An archived one says what its rules still do, and - where they
           * can be changed - why it has no Add. A view that changes nothing
           * says only the first.
           */
          description:
            isArchivedValue(severity) && props.archivedCardDescription
              ? joinSentences([
                  props.archivedCardDescription,
                  isEditable
                    ? translator.translateText(
                        ARCHIVED_SEVERITY_RULES_EDIT_NOTE,
                      ) || ARCHIVED_SEVERITY_RULES_EDIT_NOTE
                    : "",
                ])
              : props.cardDescription,
        }}
        noItemsMessage={props.noItemsMessage || DEFAULT_NO_ITEMS_MESSAGE}
        /*
         * The form offers exactly what the server will accept on the path it is
         * being submitted on, which is not the same list for create and edit.
         *
         * On create both fields are real: `onBeforeCreate` below maps the chosen
         * method onto whichever of the seven foreign keys it belongs to, and the
         * model's create access control opens all seven.
         *
         * On EDIT the method dropdown is withheld, and that is a deliberate
         * subtraction rather than an oversight. It is an `overrideField`, so its
         * value travels in `miscDataProps` and is applied by `onBeforeCreate` -
         * and ModelForm calls that hook only for FormType.Create, while
         * BaseAPI.updateItem never reads `miscDataProps` at all. Rendering it
         * here would give an administrator a dropdown that accepts a choice,
         * reports "Saved", and changes nothing: the rule would keep paging the
         * old device while the screen claimed otherwise. That is a worse failure
         * than not offering the control, and re-pointing a rule at a different
         * method is still available as remove-and-re-add. See the note in the
         * file header of the admin page for what would have to change server-
         * side to make the dropdown honest on update.
         *
         * `isOptOut` is likewise absent from both forms. It is updatable
         * server-side, but neither direction can be expressed as a free toggle
         * without producing a row the create path would have refused: switching
         * it on leaves a rule that both names a method and says never to use
         * one, switching it off leaves a rule with no method at all, and there
         * is no update-side validation to catch either. Lifting an opt-out is
         * deleting the row - which returns the cell to "no rule", the state the
         * fallback rescues - and the method column below now labels opt-out rows
         * so the administrator can tell which row that is.
         */
        formFields={[
          {
            overrideField: {
              notificationMethod: true,
            },
            showEvenIfPermissionDoesNotExist: true,
            overrideFieldKey: "notificationMethod",
            title: "Notification Method",
            description: notificationMethodFieldDescription,
            fieldType: FormFieldSchemaType.Dropdown,
            required: true,
            placeholder: "Notification Method",
            dropdownOptions: notificationMethodsDropdownOptions,
            doNotShowWhenEditing: true,
          },
          /*
           * Shown once a phone is picked above, starting on the column's
           * default (Critical) like every create form field. Required, so it
           * is not labelled optional: one of the two always applies, and it
           * starts answered. Hidden, it is not validated and the rule is
           * stored with that default, which is meaningless on a rule that
           * pages anything but a phone. Changed later from the rule's row,
           * not from the edit form - see PUSH NOTIFICATION LEVEL above.
           */
          {
            field: {
              pushNotificationLevel: true,
            },
            title: "Push notification",
            description:
              "A critical alert rings through only on a phone with Critical On-Call Alerts turned on in the OneUptime On-Call app.",
            fieldType: FormFieldSchemaType.CardSelect,
            cardSelectOptions: getPushNotificationLevelCardSelectOptions(),
            cardSelectSingleColumn: true,
            required: true,
            doNotShowWhenEditing: true,
            showIf: (values: FormValues<UserNotificationRule>): boolean => {
              return isPushMethodWithLevel(
                (values as Record<string, unknown>)["notificationMethod"],
              );
            },
            dataTestId: "push-notification-level-field",
          },
          /*
           * Shown once a push method is picked - a browser included - and
           * starting on "Don't repeat": the column's default, which ModelForm
           * starts a Create form's field on (CreateFormDefaults). Changed
           * later from the rule's row, like the level above.
           */
          {
            field: {
              repeatEveryMinutes: true,
            },
            title: "Repeat until acknowledged",
            description:
              "Send the push again this often until somebody acknowledges, up to 10 more times.",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: PUSH_REPEAT_DROPDOWN_OPTIONS,
            required: true,
            doNotShowWhenEditing: true,
            showIf: (values: FormValues<UserNotificationRule>): boolean => {
              return isPushMethod(
                (values as Record<string, unknown>)["notificationMethod"],
              );
            },
            dataTestId: "push-repeat-field",
          },
          {
            field: {
              notifyAfterMinutes: true,
            },
            title: notifyAfterFieldTitle,
            /*
             * Its own line: the column's "How long should we wait before
             * sending a notification to the user after the event has
             * occurred?" spoke of "the user" to the user. Worded for both
             * forms - your own rules and someone else's (onBehalfOfName) -
             * and "being paged", not "the page", which read as a web page.
             */
            description: "How long after being paged to use this method.",
            fieldType: FormFieldSchemaType.Dropdown,
            required: true,
            placeholder: "Immediately",
            dropdownOptions: NotifyAfterDropdownOptions,
          },
        ]}
        showRefreshButton={true}
        selectMoreFields={{
          ...methodProjection,
          /*
           * Selected for the cell below rather than for a column of its own. A
           * whole column that reads "No" on every ordinary rule spends the
           * width of a column to say nothing.
           */
          isOptOut: true,
          /*
           * For the push level under the method, likewise in the method cell:
           * as its own column it would be a dash on every rule that does not
           * page a phone. The phone's id is how the cell knows a rule is a
           * push rule, and which loaded device it pages - an id, which the
           * admin projection above already asks for and which is no more
           * than it is.
           */
          pushNotificationLevel: true,
          repeatEveryMinutes: true,
          userPushId: true,
        }}
        filters={[]}
        columns={[
          {
            field: methodProjection as SelectEntityField<UserNotificationRule>,
            title: "Notification Method",
            type: FieldType.Text,
            /*
             * The push level under a phone can carry a sentence - the note
             * that the phone has not turned critical alerts on - and a body
             * cell does not wrap unless it is told to: the note would run
             * across the delay column beside it.
             */
            wrapContent: true,
            getElement: (item: UserNotificationRule): ReactElement => {
              const methodElement: ReactElement = getMethodElement(item);

              // An opt-out row pages nothing, so it has no level either.
              const pushControlsElement: ReactElement | null = item["isOptOut"]
                ? null
                : getPushControlsElement(item);

              if (!pushControlsElement) {
                return methodElement;
              }

              return (
                <div>
                  {methodElement}
                  {pushControlsElement}
                </div>
              );
            },
          },
          {
            field: {
              notifyAfterMinutes: true,
            },
            title: "Notify After",
            type: FieldType.Text,
            getElement: (item: UserNotificationRule): ReactElement => {
              /*
               * A muted rule has no delay to speak of, and the stored zero
               * would otherwise render as "Immediately" - the exact opposite of
               * what the row means, sitting one cell away from the word Muted.
               */
              if (item["isOptOut"]) {
                return <p className="text-gray-500">&mdash;</p>;
              }

              return (
                <div>
                  {item["notifyAfterMinutes"] === 0 && (
                    <p>{translator.translateText("Immediately")}</p>
                  )}
                  {(item["notifyAfterMinutes"] as number) > 0 && (
                    <p>
                      {translator.translatePlural(
                        {
                          one: "{{count}} minute",
                          other: "{{count}} minutes",
                        },
                        item["notifyAfterMinutes"] as number,
                      )}
                    </p>
                  )}
                </div>
              );
            },
          },
        ]}
      />
    );
  };

  /*
   * The nine method models, read for the signed-in user and nobody else.
   *
   * Every query below is scoped to `targetUserId`, and this function is only
   * ever called when that IS the signed-in user - which is the same predicate
   * the models enforce, so these reads are answered rather than refused. For any
   * other user the caller supplies the list instead; see `notificationMethods`
   * on ComponentProps for why the two paths cannot be the same one.
   *
   * All ten are asked for at once rather than one after another: they do not
   * depend on each other, and on the On-Call Rules page each tab mounts its
   * own table, so this runs every time a tab is opened.
   */
  const loadOwnNotificationMethods: PromiseVoidFunction =
    async (): Promise<void> => {
      const [
        userEmails,
        userSMSes,
        userCalls,
        userPushDevices,
        userWhatsAppList,
        userTelegramList,
        userSlackList,
        userMicrosoftTeamsList,
        userMattermostList,
        userWebhookList,
      ]: [
        ListResult<UserEmail>,
        ListResult<UserSMS>,
        ListResult<UserCall>,
        ListResult<UserPush>,
        ListResult<UserWhatsApp>,
        ListResult<UserTelegram>,
        ListResult<UserSlack>,
        ListResult<UserMicrosoftTeams>,
        ListResult<UserMattermost>,
        ListResult<UserWebhook>,
      ] = await Promise.all([
        ModelAPI.getList<UserEmail>({
          modelType: UserEmail,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
            isVerified: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            email: true,
          },
          sort: {},
        }),
        /*
         * Your numbers, verified or not, with whether an administrator added
         * each: one that waits for its code is offered only when a page
         * would reach it (isPagedPhone below, #12627).
         */
        ModelAPI.getList<UserSMS>({
          modelType: UserSMS,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            phone: true,
            isVerified: true,
            isAddedByAdmin: true,
          },
          sort: {},
        }),
        ModelAPI.getList<UserCall>({
          modelType: UserCall,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            phone: true,
            isVerified: true,
            isAddedByAdmin: true,
          },
          sort: {},
        }),
        ModelAPI.getList<UserPush>({
          modelType: UserPush,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
            isVerified: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            deviceName: true,
            deviceType: true,
            /*
             * Whether the phone turned critical alerts on, for the note
             * under a Critical push rule that it will not ring through yet.
             * Readable here because these are the viewer's own devices.
             */
            isCriticalAlertEnabled: true,
          },
          sort: {},
        }),
        ModelAPI.getList<UserWhatsApp>({
          modelType: UserWhatsApp,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
            isVerified: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            phone: true,
          },
          sort: {},
        }),
        ModelAPI.getList<UserTelegram>({
          modelType: UserTelegram,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
            isVerified: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            telegramUserHandle: true,
            telegramChatId: true,
          },
          sort: {},
        }),
        ModelAPI.getList<UserSlack>({
          modelType: UserSlack,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
            isVerified: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            slackUserName: true,
            slackUserId: true,
          },
          sort: {},
        }),
        ModelAPI.getList<UserMicrosoftTeams>({
          modelType: UserMicrosoftTeams,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
            isVerified: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            microsoftTeamsUserName: true,
            microsoftTeamsUserId: true,
          },
          sort: {},
        }),
        ModelAPI.getList<UserMattermost>({
          modelType: UserMattermost,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
            isVerified: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            mattermostUserName: true,
            mattermostUserId: true,
          },
          sort: {},
        }),
        /*
         * Webhooks are the one method with no verification step - there is no
         * device to confirm - so unlike the others above this query has no
         * `isVerified` filter, nor a check after it (the phone numbers have
         * one). That asymmetry predates this component; it is
         * carried over deliberately rather than "fixed", because adding the
         * filter here would silently drop every existing webhook rule from the
         * dropdown.
         */
        ModelAPI.getList<UserWebhook>({
          modelType: UserWebhook,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            userId: targetUserId!,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            name: true,
          },
          sort: {},
        }),
      ]);

      /*
       * Of your numbers, the ones a page reaches: every verified one, and one
       * an administrator added while this server pages it before it is
       * verified (#12627) - the server asked only when you have such a number.
       */
      const allowUnverifiedAdminPhoneNotifications: boolean =
        await readAllowUnverifiedAdminPhoneNotificationsFor({
          userId: targetUserId!,
          rows: [...userSMSes.data, ...userCalls.data],
        });

      const isPagedPhone: (row: UserSMS | UserCall) => boolean = (
        row: UserSMS | UserCall,
      ): boolean => {
        return isOwnPhonePaged({
          row: row,
          allowUnverifiedAdminPhoneNotifications:
            allowUnverifiedAdminPhoneNotifications,
        });
      };

      setUserEmails(userEmails.data);
      setUserSMSs(userSMSes.data.filter(isPagedPhone));
      setUserCalls(userCalls.data.filter(isPagedPhone));
      setUserPush(userPushDevices.data);
      setUserWhatsApps(userWhatsAppList.data);
      setUserTelegrams(userTelegramList.data);
      setUserSlacks(userSlackList.data);
      setUserMicrosoftTeamsAccounts(userMicrosoftTeamsList.data);
      setUserMattermostAccounts(userMattermostList.data);
      setUserWebhooks(userWebhookList.data);

      /*
       * The server's custom channels, which nobody owns. Read beside the
       * person's own methods and never waited for: a channel list that is
       * slow or could not be read leaves the table and the rest of the
       * dropdown as they are. It then offers no channel, and the server has
       * the last word on any that is named.
       */
      loadCustomNotificationChannels()
        .then((channels: Array<CustomNotificationChannel>) => {
          setCustomNotificationChannels(channels);
        })
        .catch(() => {
          setCustomNotificationChannels([]);
        });
    };

  const init: PromiseVoidFunction = async (): Promise<void> => {
    setError("");
    setIsLoading(true);

    try {
      /*
       * The severities and (on your own page) your methods, at the same time.
       * Most severe first (order 1 is the most severe), the order the
       * project's own severity settings list them in.
       */
      const [severityList]: [ListResult<OnCallRuleSeverity>, void] =
        await Promise.all([
          ModelAPI.getList({
            modelType: props.severityModelType,
            query: {
              projectId: ProjectUtil.getCurrentProjectId()!,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              name: true,
              color: true,
              // Archived ones are drawn last, and only while they have rules.
              isArchived: true,
            },
            sort: {
              order: SortOrder.Ascending,
            },
          }),
          isViewerTheOwner ? loadOwnNotificationMethods() : Promise.resolve(),
        ]);

      /*
       * Which archived severities the person still has rules for: one count
       * each, and a project has few archived severities. A count that fails
       * draws the card, as a live one would be.
       */
      const archivedWithRules: Set<string> = new Set<string>();

      await Promise.all(
        severityList.data
          .filter((severity: OnCallRuleSeverity): boolean => {
            return isArchivedValue(severity) && Boolean(severity.id);
          })
          .map(async (severity: OnCallRuleSeverity): Promise<void> => {
            const severityId: string = severity.id!.toString();

            try {
              const ruleCount: number =
                await ModelAPI.count<UserNotificationRule>({
                  modelType: UserNotificationRule,
                  query: {
                    projectId: ProjectUtil.getCurrentProjectId()!,
                    userId: targetUserId!,
                    ruleType: props.ruleType,
                    ...getSeverityFilter(severity.id || undefined),
                  },
                });

              if (ruleCount > 0) {
                archivedWithRules.add(severityId);
              }
            } catch {
              archivedWithRules.add(severityId);
            }
          }),
      );

      setSeverities(
        getSeveritiesToDraw({
          severities: severityList.data,
          hasRules: (severity: OnCallRuleSeverity): boolean => {
            return archivedWithRules.has(severity.id?.toString() || "");
          },
        }),
      );
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    init().catch((err: Error) => {
      setError(err.toString());
    });
    /*
     * The two things that change what this fetch returns: whose methods to load
     * and which severity model to enumerate. Each tab mounts its own instance,
     * so both are fixed for the life of a tab and this behaves as a mount-once
     * effect. An instance that is pointed somewhere else would otherwise keep
     * a stale severity list and render tables banded by the previous kind.
     */
  }, [targetUserId?.toString(), props.severityModelType]);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  return (
    <Fragment>
      <div>
        {severities.map((severity: OnCallRuleSeverity, i: number) => {
          return <div key={i}>{getModelTable(severity)}</div>;
        })}
      </div>

      {/*
       * Mounted conditionally so each open is a fresh mount: the modal reads
       * the user's rules when it mounts, and a cached list would let the second
       * delete of a session be explained by the state before the first one.
       *
       * `targetUserId` and not `User.getUserId()`, so the counts are about the
       * rules on screen. It is only ever reached when the two are the same
       * person - see `isDeleteGuarded` - and spelling it as the target is what
       * keeps that true if the guard is ever widened.
       */}
      {ruleToDelete ? (
        <DeletionImpactModal
          target={{
            type: "rule",
            ruleId: ruleToDelete.id?.toString() || "",
          }}
          userId={targetUserId}
          projectId={ProjectUtil.getCurrentProjectId()}
          title="Delete Notification Rule"
          submitButtonText="Delete"
          isDeleting={isDeletingRule}
          onClose={() => {
            setRuleToDelete(null);
          }}
          onConfirm={() => {
            deleteRule(ruleToDelete).catch((err: Error) => {
              setDeleteError(API.getFriendlyMessage(err));
              setRuleToDelete(null);
              setIsDeletingRule(false);
            });
          }}
        />
      ) : (
        <></>
      )}

      {/*
       * The delete's own failure, which the impact modal has no room for: it is
       * showing what the delete WOULD cost, and by the time this is set the
       * delete has already been attempted and refused.
       */}
      {deleteError ? (
        <ConfirmModal
          title="Error"
          description={deleteError}
          // "The notification rule was not deleted.", where nobody said why (#7680).
          errorWhatFailed={getDeleteWhatFailed(translator, "Notification Rule")}
          submitButtonText="Close"
          submitButtonType={ButtonStyleType.NORMAL}
          onSubmit={() => {
            setDeleteError("");
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default OnCallRulesTable;

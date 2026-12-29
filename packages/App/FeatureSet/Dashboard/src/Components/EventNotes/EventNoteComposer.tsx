import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { NoteTemplateVariables } from "Common/Utils/Incident/IncidentNoteTemplateVariables";
import GenerateFromAIModal from "Common/UI/Components/AI/GenerateFromAIModal";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { HeldPermissions } from "Common/Types/HeldPermissions";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
  PermissionGateOptions,
} from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGateOptions } from "Common/UI/Utils/PrivateRecordScope";
import useTranslateValue from "Common/UI/Utils/Translation";
import User from "Common/UI/Utils/User";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  composedValue,
  formatList,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import React, {
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { EventNoteKind } from "./EventNoteKind";
import {
  EventNoteDraft,
  EventNoteDraftKey,
  getEventNoteDraftStorageKey,
} from "./EventNoteDraftStorage";
import {
  NoteActionFailedCopy,
  NotesCopy,
  applyTemplateToDraft,
  canWriteNoteColumn,
  getNotesCopy,
  getRouteWithComposerOpen,
  isNoteBlank,
} from "./EventNotesUtil";
import useAiOffered from "../../Utils/UseAiOffered";
import NoteComposer, {
  AudienceBadge,
  NoteComposerValues,
  NotifyOption,
} from "./NoteComposer";
import NotePrompt from "./NotePrompt";
import NoteTemplateMenu, { NoteTemplateOption } from "./NoteTemplateMenu";
import { loadNoteTemplateOptions } from "./NoteTemplateOptions";
import {
  PRIVATE_EVENT_PRIVATE_NOTE_ACTION,
  getPrivateEventPublicNoteRefusal,
} from "./PrivateEventNotesCopy";
import usePublicNoteApproval, {
  UsePublicNoteApprovalResult,
} from "./PublicNoteApproval/usePublicNoteApproval";
import {
  PublicNoteApprovalCopy,
  getApproverNames,
  hasNoActiveApprovers,
} from "./PublicNoteApproval/PublicNoteApprovalUtil";
import {
  getCreateNotifyDescriptions,
  getPublicNotesCopyForReach,
  NotifyDescriptions,
} from "./PublicNoteReachCopy";
import useEventNoteDraft, { EventNoteDraftHandle } from "./useEventNoteDraft";
import usePublicNoteReach, {
  PublicNoteReachRequest,
  PublicNoteReachState,
} from "./usePublicNoteReach";

/*
 * The composer on an event's own page, at the top of its feed, where both
 * kinds of note are written in one place (useFeedNoteComposer).
 */
export interface FeedNoteComposerParts {
  /*
   * Private or Public, in the open composer (NoteAudienceSwitch). Held while
   * the note is posted: what is on its way stays the kind it was sent as.
   */
  getAudienceSwitch?: ((isPosting: boolean) => ReactElement) | undefined;
  // What the folded line offers at its end, for Templates and Draft with AI.
  promptActions?: ReactElement | undefined;
}

export interface ComponentProps<TNote extends BaseModel> {
  kind: EventNoteKind<TNote>;
  /*
   * The project the note is saved in. Without one nothing is posted, and the
   * composer says why.
   */
  projectId: ObjectID | null;
  /*
   * Folded to one line until it is opened. The page holds whether it is, so
   * its own ways in open it too: an empty list's button, "Post Update" in
   * an event's header.
   */
  isOpen: boolean;
  onOpenChange: (isOpen: boolean) => void;
  /*
   * After a note is saved: the page reads its notes, or its feed, again. The
   * composer is empty by then, and stays open for the next note unless the
   * page folds it.
   */
  onPosted: () => Promise<void> | void;
  /*
   * Whether a status page shows the event, and whether a note notifies
   * anyone, as the Notes page has asked it already for its notes
   * (usePublicNoteReach). Left out - in a feed - the composer asks itself,
   * through the kind's statusPageReach.
   */
  statusPageReach?: PublicNoteReachState | undefined;
  feed?: FeedNoteComposerParts | undefined;
}

// Why a note was not posted, for the draft it was.
interface PostError {
  draftStorageKey: string;
  message: string;
}

export interface NoteCreateGate {
  isShown: boolean;
  isDisabled: boolean;
  tooltip?: string | undefined;
}

/*
 * Whether writing a note of this kind is offered: allowed; locked with the
 * missing permission as the reason; or, while the permissions have not
 * arrived (or nothing could grant it), not offered at all. The same gate the
 * Notes page's composer and the feed's use.
 */
export function getNoteCreateGate(
  modelType: {
    new (): BaseModel;
  },
  // The page's private record scope, when it is open on one.
  options?: PermissionGateOptions | undefined,
): NoteCreateGate {
  const result: PermissionGateResult = PermissionGate.check(
    new modelType(),
    ModelAction.Create,
    options,
  );

  if (result.isAllowed) {
    return { isShown: true, isDisabled: false };
  }

  if (result.disabledReason) {
    return { isShown: true, isDisabled: true, tooltip: result.disabledReason };
  }

  return { isShown: false, isDisabled: true };
}

/*
 * Whether a note gate refuses the note, saying why: shown, and locked. Not
 * a refusal while the permissions have not arrived (not shown), when
 * whether the reader may is not known yet.
 */
export function isNoteCreateRefused(gate: NoteCreateGate): boolean {
  return gate.isShown && gate.isDisabled;
}

// Whether a note gate lets the reader write one now.
export function isNoteCreateOffered(gate: NoteCreateGate): boolean {
  return gate.isShown && !gate.isDisabled;
}

/*
 * The same, for one kind of note on one event: a private incident or
 * episode takes no public notes (EventNoteKind.isPrivateEvent), so "Public"
 * is locked with why, whatever the permissions say - the server refuses one
 * with the same words. They point to a private note instead, unless
 * `isPrivateNoteOffered` is false: the reader may not add one either (on a
 * private record's page, their team that owns it may not).
 */
export function getNoteKindCreateGate(
  kind: EventNoteKind<BaseModel>,
  translator?: Translator | undefined,
  // The page's private record scope, when it is open on one.
  options?: PermissionGateOptions | undefined,
  isPrivateNoteOffered?: boolean | undefined,
): NoteCreateGate {
  if (kind.isPrivateEvent && kind.visibility === "public") {
    return {
      isShown: true,
      isDisabled: true,
      tooltip: getPrivateEventPublicNoteRefusal(
        kind.eventNoun,
        translator,
        isPrivateNoteOffered !== false,
      ),
    };
  }

  return getNoteCreateGate(kind.modelType, options);
}

// Whose draft it is, and of which note (EventNoteDraftStorage).
export function getEventNoteDraftKey(
  kind: EventNoteKind<BaseModel>,
  projectId: ObjectID | null,
): EventNoteDraftKey {
  return {
    userId: User.getUserId().toString(),
    projectId: projectId?.toString() || "",
    recordType: kind.parentIdField,
    recordId: kind.parentId.toString(),
    visibility: kind.visibility,
  };
}

/*
 * Writing a new note on an incident, alert, scheduled maintenance event or
 * episode: the draft, Templates (their {{placeholders}} filled with the
 * event's values), Draft with AI, attachments, the posting time, and - on a
 * public note - "Notify status page subscribers" with who it reaches and
 * Preview notification. Then posting it.
 *
 * It opens where it is, from one line: above the notes on the Notes page
 * (EventNotes), and at the top of the feed on the event's own page
 * (useFeedNoteComposer), so what the note is about stays on the screen while
 * it is written. Both read the note's kind from the same place (NoteKinds/),
 * so a note written from the feed is the same note, written the same way, as
 * one written on its page.
 *
 * What is written is kept as it is typed (useEventNoteDraft). So Close asks
 * nothing and loses nothing: the line shows the draft. Only Discard throws
 * it away, and asks first.
 */
function EventNoteComposer<TNote extends BaseModel>(
  props: ComponentProps<TNote>,
): ReactElement {
  const translator: Translator = useTranslator();
  const { translateString } = useTranslateValue();
  const tx: (value: string) => string = (value: string): string => {
    return translateString(value) || value;
  };

  const kind: EventNoteKind<TNote> = props.kind;

  const model: TNote = useMemo(() => {
    return new kind.modelType();
  }, [kind.modelType]);

  const isPublic: boolean = kind.visibility === "public";

  /*
   * What the viewer holds, blocks included - on a private record's page,
   * what they hold on the record: its notes are posted only by a team of
   * theirs that owns it (PrivateRecordScope).
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(model);

  const createGate: PermissionGateResult = PermissionGate.check(
    model,
    ModelAction.Create,
    privateRecordOptions,
  );

  // A feed is read far more often than it is written to: it asks once opened.
  const isAsking: boolean = props.isOpen || !props.feed;

  /*
   * Whether a status page shows the event, and whether a note posted now
   * notifies anyone - asked here only when the page has not asked it for
   * the composer, and only where a public note can be written: not on a
   * private incident or episode, which takes none.
   */
  const ownReachRequest: PublicNoteReachRequest | null =
    isAsking &&
    !props.statusPageReach &&
    isPublic &&
    kind.statusPageReach &&
    !kind.isPrivateEvent &&
    createGate.isAllowed
      ? {
          apiPath: kind.statusPageReach.apiPath,
          eventId: kind.parentId,
        }
      : null;
  const ownReach: PublicNoteReachState = usePublicNoteReach(ownReachRequest);
  const reach: PublicNoteReachState = props.statusPageReach || ownReach;

  /*
   * "Public" says where the note shows only once that is known, and never
   * that a status page shows it when none does (PublicNoteReachCopy).
   */
  const visibilityCopy: NotesCopy = getNotesCopy(
    kind.visibility,
    kind.eventNoun,
    translator,
  );
  const copy: NotesCopy = isPublic
    ? getPublicNotesCopyForReach({
        copy: visibilityCopy,
        eventNoun: kind.eventNoun,
        reach: reach.reach,
        translator: translator,
      })
    : visibilityCopy;

  /*
   * When the project asks for this kind of note to be approved, the
   * composer says so before it is sent - and who approves - and sends it
   * for approval rather than posting it (PublicNoteApproval).
   */
  const approval: UsePublicNoteApprovalResult = usePublicNoteApproval({
    apiPath: isPublic && isAsking ? kind.approval?.apiPath : undefined,
    notes: [],
  });
  const isApprovalRequired: boolean = Boolean(approval.policy?.isRequired);
  const firstStepApprovers: Array<string> = getApproverNames(
    approval.policy?.steps[0],
  );
  const firstStepHasNoActiveApprovers: boolean = hasNoActiveApprovers(
    approval.policy?.steps[0],
  );
  const submitLabel: string = isApprovalRequired
    ? PublicNoteApprovalCopy.composerSubmit
    : copy.submitLabel;
  const approvalNotice: ReactElement | undefined = isApprovalRequired ? (
    <div data-testid="note-composer-approval-notice">
      <p>
        {tx(PublicNoteApprovalCopy.composerNotice)}
        {firstStepApprovers.length > 0
          ? ` ${translator.translateTemplate(
              PublicNoteApprovalCopy.composerNoticeApprovers,
              {
                approvers: composedValue((sentence: Translator): string => {
                  return formatList(firstStepApprovers, sentence);
                }),
              },
            )}`
          : ""}
      </p>
      {firstStepHasNoActiveApprovers && (
        <p
          className="mt-1 font-medium"
          data-testid="note-composer-no-active-approvers"
        >
          {tx(PublicNoteApprovalCopy.composerNoActiveApprovers)}
        </p>
      )}
    </div>
  ) : undefined;

  const heldPermissions: HeldPermissions =
    PermissionGate.getHeldPermissions(privateRecordOptions);
  const isMasterAdmin: boolean = User.isMasterAdmin();

  const canWrite: (column: string) => boolean = (column: string): boolean => {
    return (
      model.hasColumn(column) &&
      canWriteNoteColumn({
        model,
        column,
        action: "create",
        held: heldPermissions,
        isMasterAdmin,
      })
    );
  };

  /*
   * Whether the reader may write the event's private notes instead, where
   * this kind names them (siblingModelType): on a private record's page,
   * only a team of theirs that owns it may. Not known yet - as if they may.
   */
  const isPrivateNoteOffered: boolean =
    !kind.siblingModelType ||
    !isNoteCreateRefused(
      getNoteCreateGate(kind.siblingModelType, privateRecordOptions),
    );

  /*
   * Why no note of this kind is written here: a private incident or episode
   * takes no public notes. Said where the composer would be, with the way to
   * the event's private notes - for a reader who may write one; null for
   * every other event.
   */
  const privateEventReason: string | null =
    kind.isPrivateEvent && kind.visibility === "public"
      ? getPrivateEventPublicNoteRefusal(
          kind.eventNoun,
          translator,
          isPrivateNoteOffered,
        )
      : null;

  const isCreateAttachmentsEnabled: boolean =
    Boolean(kind.attachmentApiPath) && canWrite("attachments");
  const isCreatePostedAtEditable: boolean = isPublic && canWrite("postedAt");
  const isNotifyControlShown: boolean =
    isPublic &&
    Boolean(kind.subscriberNotifications) &&
    canWrite("shouldStatusPageSubscribersBeNotifiedOnNoteCreated");

  const isNotifyingByDefault: boolean =
    kind.subscriberNotifications?.isNotifyingByDefault ?? true;

  const draftKey: EventNoteDraftKey = getEventNoteDraftKey(
    kind,
    props.projectId,
  );
  const draftStorageKey: string = getEventNoteDraftStorageKey(draftKey);

  // The drafts on their way to the server: another one can be opened meanwhile.
  const [postingKeys, setPostingKeys] = useState<ReadonlyArray<string>>([]);
  const isPosting: boolean = postingKeys.includes(draftStorageKey);
  const [postError, setPostError] = useState<PostError | null>(null);

  const written: EventNoteDraftHandle = useEventNoteDraft({
    key: draftKey,
    isPosting: isPosting,
  });
  const draft: EventNoteDraft = written.draft;

  const [isDiscardConfirmOpen, setIsDiscardConfirmOpen] =
    useState<boolean>(false);
  const [isAIModalOpen, setIsAIModalOpen] = useState<boolean>(false);
  /*
   * "Draft with AI" is offered only where AI can run: with the project's AI
   * switched off it would only open a dialog the server refuses
   * (Common/Utils/Suggestions/AiSuggestion).
   */
  const isAiOffered: boolean = useAiOffered();
  const aiDraft: EventNoteKind<TNote>["ai"] = isAiOffered ? kind.ai : undefined;

  const promptRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);
  const shouldFocusPrompt: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  /*
   * Folded by the writer, or by the page after their note was posted: the
   * keyboard's place is the line it folded to, not the top of the page.
   */
  useEffect(() => {
    if (shouldFocusPrompt.current && !props.isOpen) {
      promptRef.current?.focus();
    }

    shouldFocusPrompt.current = false;
  }, [props.isOpen, written.revision]);

  const insertIntoDraft: (
    text: string,
    variables?: NoteTemplateVariables | undefined,
  ) => void = (
    text: string,
    variables?: NoteTemplateVariables | undefined,
  ): void => {
    const isInserted: boolean = written.rewrite((note: string): string => {
      return applyTemplateToDraft(note, text, variables);
    });

    if (isInserted) {
      props.onOpenChange(true);
    }
  };

  /*
   * A template goes in with its placeholders filled. Reading the values must
   * never cost the author the template: if it fails, the template goes in as
   * written and they fill the placeholders in by hand.
   */
  const insertTemplateIntoDraft: (
    templateNote: string,
  ) => Promise<void> = async (templateNote: string): Promise<void> => {
    let variables: NoteTemplateVariables | undefined = undefined;

    if (kind.templateVariables) {
      try {
        variables = await kind.templateVariables();
      } catch {
        variables = undefined;
      }
    }

    insertIntoDraft(templateNote, variables);
  };

  const postNote: () => Promise<void> = async (): Promise<void> => {
    if (isNoteBlank(draft.note) || isPosting) {
      return;
    }

    setPostError(null);

    if (!props.projectId) {
      setPostError({
        draftStorageKey: draftStorageKey,
        message: tx(
          "Select a project before posting a note. Project ID cannot be null.",
        ),
      });
      return;
    }

    setPostingKeys((keys: ReadonlyArray<string>): ReadonlyArray<string> => {
      return [...keys, draftStorageKey];
    });

    try {
      const note: TNote = new kind.modelType();
      const record: JSONObject = note as unknown as JSONObject;

      record["note"] = draft.note;
      record[kind.parentIdField] = kind.parentId;
      record["projectId"] = props.projectId;

      if (isCreateAttachmentsEnabled && draft.attachments.length > 0) {
        record["attachments"] = draft.attachments;
      }

      if (isNotifyControlShown) {
        /*
         * Always sent, never left to the default: an unsent flag makes the
         * server fall back to the event's setting, which is not necessarily
         * what the box showed.
         */
        record["shouldStatusPageSubscribersBeNotifiedOnNoteCreated"] =
          draft.shouldNotify ?? isNotifyingByDefault;
      }

      if (isCreatePostedAtEditable) {
        record["postedAt"] = draft.postedAt || OneUptimeDate.getCurrentDate();
      }

      await ModelAPI.create<TNote>({
        model: note,
        modelType: kind.modelType,
      });

      written.forgetPosted(draft);
      shouldFocusPrompt.current = true;

      await props.onPosted();
    } catch (err) {
      setPostError({
        draftStorageKey: draftStorageKey,
        message: API.getFriendlyMessage(err),
      });
    }

    setPostingKeys((keys: ReadonlyArray<string>): ReadonlyArray<string> => {
      return keys.filter((key: string): boolean => {
        return key !== draftStorageKey;
      });
    });
  };

  // Folds it to its line, where the draft waits.
  const close: () => void = (): void => {
    shouldFocusPrompt.current = true;
    props.onOpenChange(false);
  };

  const loadTemplates: () => Promise<
    Array<NoteTemplateOption>
  > = async (): Promise<Array<NoteTemplateOption>> => {
    if (!kind.templates) {
      return [];
    }

    return loadNoteTemplateOptions(kind.templates.modelType);
  };

  /*
   * What posting does, ticked and unticked, as it is true for this event:
   * whether a status page shows it and one that does notifies, or why not
   * (PublicNoteReachCopy) - nothing promised while that is not known. English
   * keys, looked up where NoteComposer shows them; translationKey() is what
   * lets the extractor find the title in an object like this one.
   */
  const notifyDescriptions: NotifyDescriptions = getCreateNotifyDescriptions({
    eventNoun: kind.eventNoun,
    reach: reach.reach,
    isNotifyingByDefault: isNotifyingByDefault,
    quietDescription: kind.subscriberNotifications?.quietDescription || "",
  });

  const createNotifyOption: NotifyOption | undefined = isNotifyControlShown
    ? {
        title: translationKey("Notify status page subscribers"),
        checkedDescription: notifyDescriptions.checked,
        uncheckedDescription: notifyDescriptions.unchecked,
      }
    : undefined;

  const composerActions: ReactElement = (
    <>
      {kind.templates && (
        <NoteTemplateMenu
          loadTemplates={loadTemplates}
          settingsRoute={kind.templates.settingsRoute}
          isOpeningUpwards={props.isOpen}
          onPick={(template: NoteTemplateOption) => {
            void insertTemplateIntoDraft(template.note);
          }}
        />
      )}
      {aiDraft && (
        <button
          type="button"
          data-testid="note-ai-button"
          onClick={() => {
            setIsAIModalOpen(true);
          }}
          className="inline-flex h-8 items-center gap-1.5 rounded-md px-2.5 text-sm font-medium text-gray-600 transition hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
        >
          <Icon icon={IconProp.Sparkles} className="h-4 w-4 text-violet-500" />
          <span>{tx("Draft with AI")}</span>
        </button>
      )}
    </>
  );

  const getLockedMessage: (reason: string) => ReactElement = (
    reason: string,
  ): ReactElement => {
    return (
      <div
        className="flex items-start gap-3 rounded-xl border border-dashed border-gray-300 bg-white px-4 py-3 text-sm text-gray-600"
        data-testid="note-composer-locked"
      >
        <Icon icon={IconProp.Lock} className="mt-0.5 h-4 w-4 text-gray-400" />
        <span>{tx(reason)}</span>
      </div>
    );
  };

  /*
   * Where the composer would be on a private incident or episode: why it
   * takes no public notes, and - where the event's private notes are - the
   * way there.
   */
  const getPrivateEventMessage: (reason: string) => ReactElement = (
    reason: string,
  ): ReactElement => {
    return (
      <div
        className="flex flex-col gap-3 rounded-xl border border-dashed border-gray-300 bg-white px-4 py-3 text-sm text-gray-600 sm:flex-row sm:items-center sm:justify-between"
        data-testid="note-composer-private-event"
      >
        <div className="flex min-w-0 items-start gap-3">
          <Icon
            icon={IconProp.Lock}
            className="mt-0.5 h-4 w-4 shrink-0 text-gray-400"
          />
          <span>{reason}</span>
        </div>
        {kind.siblingRoute && isPrivateNoteOffered && (
          <Link
            to={getRouteWithComposerOpen(kind.siblingRoute)}
            className="inline-flex h-8 shrink-0 items-center gap-1.5 self-start rounded-md border border-gray-300 bg-white px-3 text-sm font-medium text-gray-700 shadow-sm transition hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 sm:self-auto"
          >
            <Icon icon={IconProp.Lock} className="h-4 w-4 text-amber-600" />
            <span>{tx(PRIVATE_EVENT_PRIVATE_NOTE_ACTION)}</span>
          </Link>
        )}
      </div>
    );
  };

  const getNoteComposer: () => ReactElement = (): ReactElement => {
    return (
      <NoteComposer
        key={`composer-${written.revision}`}
        mode="create"
        visibility={kind.visibility}
        audienceSwitch={props.feed?.getAudienceSwitch?.(isPosting)}
        copy={copy}
        values={{
          note: draft.note,
          attachments: draft.attachments,
          shouldNotify: draft.shouldNotify ?? isNotifyingByDefault,
          postedAt: draft.postedAt,
        }}
        onChange={(values: NoteComposerValues): void => {
          written.write({
            ...values,
            // Kept only once it is not what the event does by itself.
            shouldNotify:
              values.shouldNotify === isNotifyingByDefault
                ? undefined
                : values.shouldNotify,
          });
        }}
        editorKey={`create-${written.revision}`}
        isAttachmentsEnabled={isCreateAttachmentsEnabled}
        notifyOption={createNotifyOption}
        notifyAudience={kind.subscriberNotifications?.audienceSummary}
        notifyPreview={
          kind.subscriberNotifications?.renderPreview
            ? (values: NoteComposerValues): ReactElement => {
                return kind.subscriberNotifications!.renderPreview!({
                  note: values.note,
                  postedAt: values.postedAt,
                });
              }
            : undefined
        }
        isPostedAtEditable={isCreatePostedAtEditable}
        isSubmitting={isPosting}
        error={
          postError?.draftStorageKey === draftStorageKey
            ? postError.message
            : undefined
        }
        errorWhatFailed={
          isApprovalRequired
            ? PublicNoteApprovalCopy.sendFailed
            : NoteActionFailedCopy.post
        }
        isAutoFocused={true}
        leadingActions={composerActions}
        submitLabel={isApprovalRequired ? submitLabel : undefined}
        notice={approvalNotice}
        isDraftSaved={written.isSaved}
        onDiscardDraft={
          written.hasDraft
            ? () => {
                setIsDiscardConfirmOpen(true);
              }
            : undefined
        }
        isPageMainActionElsewhere={Boolean(props.feed)}
        dataTestId="note-composer"
        onSubmit={() => {
          void postNote();
        }}
        onCancel={close}
      />
    );
  };

  const getComposer: () => ReactElement | null = (): ReactElement | null => {
    if (privateEventReason) {
      return getPrivateEventMessage(privateEventReason);
    }

    if (!createGate.isAllowed) {
      if (!createGate.disabledReason) {
        return null;
      }

      return getLockedMessage(createGate.disabledReason);
    }

    if (!props.isOpen) {
      return (
        <NotePrompt
          prompt={copy.composerPrompt}
          isStarted={written.hasDraft}
          startedNote={draft.note}
          openButtonRef={promptRef}
          onOpen={() => {
            props.onOpenChange(true);
          }}
          actions={
            props.feed ? (
              props.feed.promptActions
            ) : (
              <>
                {/*
                 * On a wide screen, where the row has room for it and the
                 * whole prompt beside it.
                 */}
                <span className="me-1 max-xl:hidden xl:inline-flex">
                  <AudienceBadge
                    visibility={kind.visibility}
                    copy={copy}
                    isCompact={true}
                  />
                </span>
                {composerActions}
              </>
            )
          }
        />
      );
    }

    return getNoteComposer();
  };

  return (
    <>
      {getComposer()}

      {isDiscardConfirmOpen && (
        <ConfirmModal
          title={tx("Discard this draft?")}
          isTitleTranslated={true}
          description={tx("The note you started writing will be lost.")}
          submitButtonText={tx("Discard draft")}
          submitButtonType={ButtonStyleType.DANGER}
          closeButtonText={tx("Keep writing")}
          onClose={() => {
            setIsDiscardConfirmOpen(false);
          }}
          onSubmit={() => {
            setIsDiscardConfirmOpen(false);
            setPostError(null);
            written.discard();
            close();
          }}
        />
      )}

      {isAIModalOpen && aiDraft && (
        <GenerateFromAIModal
          title={aiDraft.title}
          description={aiDraft.description}
          templates={aiDraft.templates}
          onClose={() => {
            setIsAIModalOpen(false);
          }}
          onGenerate={aiDraft.generate}
          onSuccess={(generated: string) => {
            setIsAIModalOpen(false);
            insertIntoDraft(generated);
          }}
        />
      )}
    </>
  );
}

export default EventNoteComposer;

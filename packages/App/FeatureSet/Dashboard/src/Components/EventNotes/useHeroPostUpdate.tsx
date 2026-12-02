import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IconProp from "Common/Types/Icon/IconProp";
import PublicNoteReach from "Common/Types/StatusPage/PublicNoteReach";
import Icon from "Common/UI/Components/Icon/Icon";
import { PermissionGateOptions } from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGate } from "Common/UI/Utils/PrivateRecordScope";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { ReactElement, useEffect, useState } from "react";
import { EventPanelAction } from "../EventView/EventStatusPanel";
import {
  getNoteKindCreateGate,
  isNoteCreateRefused,
  NoteCreateGate,
} from "./EventNoteComposer";
import EventNoteComposerDialog from "./EventNoteComposerDialog";
import { EventNoteKind } from "./EventNoteKind";
import { NoteVisibility } from "./EventNotesUtil";
import { AUDIENCE_STYLES } from "./NoteComposer";
import usePublicNoteReach, {
  PublicNoteReachRequest,
  PublicNoteReachState,
} from "./usePublicNoteReach";

export interface HeroPostUpdateOptions {
  // Button id, e.g. "incident-post-update-btn" or "alert-post-update-btn".
  actionId: string;
  // Button label in English, looked up where EventStatusPanel draws it.
  actionLabel: string;
  // Dialog title in English when both public and private updates are available.
  dialogTitle?: string | undefined;
  // Public note kind (incidents have public notes; alerts do not).
  publicNoteKind?: EventNoteKind<BaseModel> | undefined;
  // Private note kind (incidents and alerts both have private notes).
  privateNoteKind: EventNoteKind<BaseModel>;
  // Called after a note is posted so the overview feed refreshes in place.
  onPosted: () => void;
}

export interface HeroPostUpdateControls {
  // The hero "Post Update" / "Add Note" secondary action button, when offered.
  actions: Array<EventPanelAction>;
  // Opens the update dialog directly (e.g. from the 1-click Acknowledge toast).
  openComposer: () => void;
  // Whether at least one note kind can be posted right now.
  canPostUpdate: boolean;
  // The open composer dialog, or null when closed.
  dialog: ReactElement | null;
}

interface OpenHeroComposer {
  visibility: NoteVisibility;
  parentId: string;
}

/*
 * Hero "Post Update" / "Add Note" action for the 3am Incident and Alert
 * overview headers: opens the shared EventNoteComposerDialog in 1 click
 * without scrolling down to the timeline feed. When both Public Status
 * Update and Private Note are available, a segmented switcher at the top of
 * the dialog lets the responder toggle visibility in place.
 */
export default function useHeroPostUpdate(
  options: HeroPostUpdateOptions,
): HeroPostUpdateControls {
  const translator: Translator = useTranslator();
  const privateRecordGate: (
    model: BaseModel,
  ) => PermissionGateOptions | undefined = usePrivateRecordGate();

  const [openComposerState, setOpenComposerState] =
    useState<OpenHeroComposer | null>(null);

  const eventId: string = options.privateNoteKind.parentId.toString();

  // Moving to another incident/alert closes any composer opened on the last one.
  useEffect(() => {
    setOpenComposerState(null);
  }, [eventId]);

  const privateGate: NoteCreateGate = getNoteKindCreateGate(
    options.privateNoteKind,
    translator,
    privateRecordGate(new options.privateNoteKind.modelType()),
  );
  const isPrivateOffered: boolean = !isNoteCreateRefused(privateGate);

  const publicGate: NoteCreateGate | null = options.publicNoteKind
    ? getNoteKindCreateGate(
        options.publicNoteKind,
        translator,
        privateRecordGate(new options.publicNoteKind.modelType()),
        isPrivateOffered,
      )
    : null;

  const canPostPublic: boolean = Boolean(
    options.publicNoteKind &&
      publicGate &&
      publicGate.isShown &&
      !publicGate.isDisabled,
  );
  const canPostPrivate: boolean = Boolean(
    privateGate.isShown && !privateGate.isDisabled,
  );
  const canPostUpdate: boolean = canPostPublic || canPostPrivate;

  // Prefer public update on public incidents when allowed; otherwise private.
  const defaultVisibility: NoteVisibility = canPostPublic
    ? "public"
    : "private";

  const openComposer: () => void = (): void => {
    if (!canPostUpdate) {
      return;
    }

    setOpenComposerState({
      visibility: defaultVisibility,
      parentId: eventId,
    });
  };

  const actions: Array<EventPanelAction> = [];

  if (canPostUpdate) {
    actions.push({
      id: options.actionId,
      label: options.actionLabel,
      icon: IconProp.Chat,
      shortcutKey: "U",
      onClick: openComposer,
    });
  } else {
    const isAnyShown: boolean = Boolean(
      privateGate.isShown || publicGate?.isShown,
    );

    if (isAnyShown) {
      const lockedTooltip: string | undefined =
        privateGate.tooltip || publicGate?.tooltip;

      actions.push({
        id: options.actionId,
        label: options.actionLabel,
        icon: IconProp.Chat,
        isDisabled: true,
        tooltip: lockedTooltip,
        onClick: () => {
          // Locked by permissions; tooltip explains why.
        },
      });
    }
  }

  const isDialogOpenForCurrentEvent: boolean = Boolean(
    openComposerState && openComposerState.parentId === eventId,
  );

  const activeVisibility: NoteVisibility =
    openComposerState?.visibility === "public" && canPostPublic
      ? "public"
      : canPostPrivate
        ? "private"
        : "public";

  const activeKind: EventNoteKind<BaseModel> | undefined =
    isDialogOpenForCurrentEvent
      ? activeVisibility === "public" && options.publicNoteKind
        ? options.publicNoteKind
        : options.privateNoteKind
      : undefined;

  const showVisibilitySwitcher: boolean = canPostPublic && canPostPrivate;

  /*
   * Ask whether a public update reaches a status page or notifies subscribers
   * once while the dialog is open, then share that answer with the composer
   * below so the audience clarity strip and the composer never disagree.
   */
  const publicReachRequest: PublicNoteReachRequest | null =
    isDialogOpenForCurrentEvent &&
    canPostPublic &&
    options.publicNoteKind?.statusPageReach &&
    !options.publicNoteKind.isPrivateEvent
      ? {
          apiPath: options.publicNoteKind.statusPageReach.apiPath,
          eventId: options.publicNoteKind.parentId,
        }
      : null;

  const publicReach: PublicNoteReachState =
    usePublicNoteReach(publicReachRequest);

  const publicAudienceMessage: string = publicReach.reach
    ? PublicNoteReach.notifiesSubscribers(publicReach.reach)
      ? translationKey(
          "Customer-facing update — publishes to status pages and notifies subscribers unless unchecked below.",
        )
      : PublicNoteReach.isShownOnAStatusPage(publicReach.reach)
        ? translationKey(
            "Customer-facing update — publishes to your status page without notifying subscribers.",
          )
        : translationKey(
            "Public update — no status page shows this record yet.",
          )
    : translationKey(
        "Public update — review status page notifications below before posting.",
      );

  const privateAudienceMessage: string = translationKey(
    "Internal note — visible only to your team, never on status pages.",
  );

  const switcherElement: ReactElement | undefined = showVisibilitySwitcher ? (
    <div className="mb-4 space-y-2">
      <div
        className="flex items-center gap-2 rounded-lg border border-gray-200 bg-gray-50 p-1"
        role="group"
        aria-label={translator.translateText("Update visibility") as string}
        data-testid="hero-post-update-visibility-switcher"
      >
        <button
          type="button"
          data-testid="hero-post-update-public-toggle"
          aria-pressed={activeVisibility === "public"}
          onClick={() => {
            setOpenComposerState({
              visibility: "public",
              parentId: eventId,
            });
          }}
          className={`inline-flex flex-1 items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-sm font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
            activeVisibility === "public"
              ? "bg-sky-50 text-sky-900 shadow-sm ring-1 ring-sky-200"
              : "text-gray-600 hover:text-gray-900"
          }`}
        >
          <Icon
            icon={AUDIENCE_STYLES.public.icon}
            className="h-4 w-4 shrink-0"
          />
          <span>{translator.translateText("Public Status Update")}</span>
        </button>
        <button
          type="button"
          data-testid="hero-post-update-private-toggle"
          aria-pressed={activeVisibility === "private"}
          onClick={() => {
            setOpenComposerState({
              visibility: "private",
              parentId: eventId,
            });
          }}
          className={`inline-flex flex-1 items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-sm font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
            activeVisibility === "private"
              ? "bg-amber-50 text-amber-900 shadow-sm ring-1 ring-amber-200"
              : "text-gray-600 hover:text-gray-900"
          }`}
        >
          <Icon
            icon={AUDIENCE_STYLES.private.icon}
            className="h-4 w-4 shrink-0"
          />
          <span>{translator.translateText("Private Note")}</span>
        </button>
      </div>
      <div
        data-testid="hero-post-update-audience-notice"
        data-visibility={activeVisibility}
        className={`flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3 py-2 text-xs ${
          activeVisibility === "public"
            ? "border-sky-200 bg-sky-50 text-sky-900"
            : "border-amber-200 bg-amber-50 text-amber-900"
        }`}
      >
        <div className="flex min-w-0 items-center gap-2">
          <Icon
            icon={
              activeVisibility === "public"
                ? AUDIENCE_STYLES.public.icon
                : AUDIENCE_STYLES.private.icon
            }
            className="h-3.5 w-3.5 shrink-0"
          />
          <span className="min-w-0">
            {translator.translateText(
              activeVisibility === "public"
                ? publicAudienceMessage
                : privateAudienceMessage,
            )}
          </span>
        </div>
        {activeVisibility === "public" && (
          <button
            type="button"
            data-testid="hero-post-update-switch-to-private"
            onClick={() => {
              setOpenComposerState({
                visibility: "private",
                parentId: eventId,
              });
            }}
            className="shrink-0 font-semibold text-sky-800 underline underline-offset-2 hover:text-sky-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            {translator.translateText("Switch to Private Note")}
          </button>
        )}
      </div>
    </div>
  ) : undefined;

  const dialog: ReactElement | null = activeKind ? (
    <EventNoteComposerDialog<BaseModel>
      /*
       * Keyed only by parent record id (never visibility) so toggling between
       * Public Status Update and Private Note keeps typed text and attachments.
       */
      key={`hero-${activeKind.parentId.toString()}`}
      kind={activeKind}
      title={
        showVisibilitySwitcher
          ? options.dialogTitle || translationKey("Post Update")
          : undefined
      }
      headerElement={switcherElement}
      statusPageReach={
        activeVisibility === "public" && publicReachRequest
          ? publicReach
          : undefined
      }
      onClose={() => {
        setOpenComposerState(null);
      }}
      onPosted={() => {
        setOpenComposerState(null);
        options.onPosted();
      }}
    />
  ) : null;

  return {
    actions,
    openComposer,
    canPostUpdate,
    dialog,
  };
}

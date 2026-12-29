import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Icon from "Common/UI/Components/Icon/Icon";
import { bringPageAnchorIntoView } from "Common/UI/Utils/PageAnchor";
import { PermissionGateOptions } from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGate } from "Common/UI/Utils/PrivateRecordScope";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { ReactElement, useEffect, useRef, useState } from "react";
import { EventPanelAction } from "../EventView/EventStatusPanel";
import EventNoteComposer, {
  getEventNoteDraftKey,
  getNoteKindCreateGate,
  isNoteCreateOffered,
  isNoteCreateRefused,
  NoteCreateGate,
} from "./EventNoteComposer";
import { moveEventNoteDraft } from "./EventNoteDraftStorage";
import { EventNoteKind } from "./EventNoteKind";
import { NoteVisibility } from "./EventNotesUtil";
import NoteAudienceSwitch from "./NoteAudienceSwitch";
import { AUDIENCE_STYLES, focusNoteEditor } from "./NoteComposer";
import { NoteDraftPill } from "./NotePrompt";
import { useKeptEventNoteDraft } from "./useEventNoteDraft";

export interface FeedNoteComposerOptions {
  // The header button's id: "incident-post-update-btn".
  actionId: string;
  // Its words in English, looked up where EventStatusPanel draws them.
  actionLabel: string;
  // For an event that has public notes: an alert has none.
  publicNoteKind?: EventNoteKind<BaseModel> | undefined;
  privateNoteKind: EventNoteKind<BaseModel>;
  /*
   * Brings the feed's tab to the front, then runs what opens the composer in
   * it. Left out on a page with no tabs.
   */
  showFeed?: ((run: () => void) => void) | undefined;
  // A note was posted: the feed has a new entry to read.
  onPosted: () => void;
}

export interface FeedNoteComposerControls {
  // "Post Update" or "Add Note" in the event's header, and its key, U.
  actions: Array<EventPanelAction>;
  // The same from elsewhere: the message that says it is acknowledged.
  openComposer: () => void;
  // Whether the reader may write either kind of note now.
  canPostUpdate: boolean;
  /*
   * The composer, for the top of the event's feed (FeedCard's composer).
   * Null for a reader who may write neither kind: the header's button is
   * locked with why.
   */
  composer: ReactElement | null;
}

interface OpenNote {
  visibility: NoteVisibility;
  // The event it was opened on.
  eventId: string;
}

/*
 * How much room the composer is left when it is brought into view: above
 * it, the app's header and the event's own bar under that
 * (EventStickyCommandBar), and a little air on either side.
 */
const COMPOSER_SCROLL_MARGIN: React.CSSProperties = {
  scrollMarginTop: "calc(var(--app-header-height, 0px) + 4.5rem)",
  scrollMarginBottom: "1rem",
};

/*
 * WRITING A NOTE ON AN EVENT'S OWN PAGE (#21625): one line at the top of the
 * feed that opens where it is into the Notes page's composer
 * (EventNoteComposer), so the alert, its header and its feed stay in sight
 * while the note about them is written.
 *
 * Every way in says which kind of note it opens, and opens that kind: the
 * line a private one, "Add Public Note" beside it and the header's "Post
 * Update" a public one. What was started as the other kind stays there, as
 * its draft. Words change from one kind to the other only by the switch in
 * the composer, in front of the person who wrote them, and only where the
 * other kind has no draft of its own - so an internal remark is never found
 * in a public note.
 *
 * On an alert, which has private notes only, and for a reader who may write
 * one kind only, there is one line for that kind and no switch.
 */
export default function useFeedNoteComposer(
  options: FeedNoteComposerOptions,
): FeedNoteComposerControls {
  const translator: Translator = useTranslator();
  /*
   * On a private record's page, its notes are written only by a team of the
   * reader's that owns it (PrivateRecordScope).
   */
  const privateRecordGate: (
    model: BaseModel,
  ) => PermissionGateOptions | undefined = usePrivateRecordGate();
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  const privateGate: NoteCreateGate = getNoteKindCreateGate(
    options.privateNoteKind,
    translator,
    privateRecordGate(new options.privateNoteKind.modelType()),
  );
  const publicGate: NoteCreateGate = options.publicNoteKind
    ? getNoteKindCreateGate(
        options.publicNoteKind,
        translator,
        privateRecordGate(new options.publicNoteKind.modelType()),
        !isNoteCreateRefused(privateGate),
      )
    : { isShown: false, isDisabled: true };

  const canPostPublic: boolean = isNoteCreateOffered(publicGate);
  const canPostPrivate: boolean = isNoteCreateOffered(privateGate);
  const canPostUpdate: boolean = canPostPublic || canPostPrivate;

  // Every kind of note on a feed is on the same event.
  const eventId: string = options.privateNoteKind.parentId.toString();
  const [openNote, setOpenNote] = useState<OpenNote | null>(null);
  // Counts the openings: one that is open already is shown, and focused, again.
  const [openCount, setOpenCount] = useState<number>(0);

  /*
   * The page stays mounted from one event to the next. The composer is
   * folded by then, for it is only open on the event it was opened on; this
   * forgets it, so coming back does not find it open.
   */
  useEffect(() => {
    setOpenNote(null);
  }, [eventId]);

  const openVisibility: NoteVisibility | null =
    openNote?.eventId === eventId ? openNote.visibility : null;
  // What the line opens: the note nobody outside the team can read, if it may.
  const lineVisibility: NoteVisibility = canPostPrivate ? "private" : "public";
  const visibility: NoteVisibility = openVisibility || lineVisibility;

  const placeRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  // As little as it takes to have all of it on the screen, then the cursor in it.
  useEffect(() => {
    if (openCount === 0 || !placeRef.current) {
      return undefined;
    }

    focusNoteEditor(placeRef.current);

    return bringPageAnchorIntoView(placeRef.current, { block: "nearest" });
  }, [openCount]);

  const open: (visibility: NoteVisibility) => void = (
    visibility: NoteVisibility,
  ): void => {
    setOpenNote({ visibility, eventId });
    setOpenCount((count: number): number => {
      return count + 1;
    });
  };

  const openComposer: () => void = (): void => {
    if (!canPostUpdate) {
      return;
    }

    const run: () => void = (): void => {
      open(canPostPublic ? "public" : "private");
    };

    if (options.showFeed) {
      options.showFeed(run);
      return;
    }

    run();
  };

  const kind: EventNoteKind<BaseModel> =
    visibility === "public" && options.publicNoteKind
      ? options.publicNoteKind
      : options.privateNoteKind;
  const otherVisibility: NoteVisibility =
    visibility === "public" ? "private" : "public";
  const otherGate: NoteCreateGate =
    otherVisibility === "public" ? publicGate : privateGate;

  const hasOtherDraft: boolean = Boolean(
    useKeptEventNoteDraft({
      ...getEventNoteDraftKey(kind, projectId),
      visibility: otherVisibility,
    }),
  );

  const switchAudience: () => void = (): void => {
    if (!hasOtherDraft) {
      moveEventNoteDraft(getEventNoteDraftKey(kind, projectId), {
        ...getEventNoteDraftKey(kind, projectId),
        visibility: otherVisibility,
      });
    }

    open(otherVisibility);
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
  } else if (privateGate.isShown || publicGate.isShown) {
    actions.push({
      id: options.actionId,
      label: options.actionLabel,
      icon: IconProp.Chat,
      isDisabled: true,
      tooltip: privateGate.tooltip || publicGate.tooltip,
      onClick: () => {
        // Locked: its tooltip says why.
      },
    });
  }

  const composer: ReactElement | null = canPostUpdate ? (
    <div ref={placeRef} style={COMPOSER_SCROLL_MARGIN}>
      <EventNoteComposer<BaseModel>
        // Its open questions, an unfinished AI draft: none goes on to another event.
        key={eventId}
        kind={kind}
        projectId={projectId}
        isOpen={openVisibility !== null}
        onOpenChange={(isOpen: boolean) => {
          if (isOpen) {
            open(visibility);
            return;
          }

          setOpenNote(null);
        }}
        onPosted={() => {
          // Unless the other kind of note was opened while it was posted.
          setOpenNote((current: OpenNote | null): OpenNote | null => {
            return current?.visibility === visibility ? null : current;
          });
          options.onPosted();
        }}
        feed={{
          getAudienceSwitch: otherGate.isShown
            ? (isPosting: boolean): ReactElement => {
                return (
                  <NoteAudienceSwitch
                    current={visibility}
                    onSwitch={switchAudience}
                    otherLockedReason={
                      otherGate.isDisabled ? otherGate.tooltip : undefined
                    }
                    isOtherStarted={hasOtherDraft}
                    isDisabled={isPosting}
                  />
                );
              }
            : undefined,
          promptActions:
            visibility === "private" && canPostPublic ? (
              <button
                type="button"
                data-testid="feed-add-public-note"
                onClick={() => {
                  open("public");
                }}
                className="inline-flex h-8 items-center gap-1.5 rounded-md px-2.5 text-sm font-medium text-gray-600 transition hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              >
                <Icon
                  icon={AUDIENCE_STYLES.public.icon}
                  className="h-4 w-4 shrink-0 text-sky-600"
                />
                <span>{translator.translateText("Add Public Note")}</span>
                {hasOtherDraft ? <NoteDraftPill /> : <></>}
              </button>
            ) : undefined,
        }}
      />
    </div>
  ) : null;

  return { actions, openComposer, canPostUpdate, composer };
}

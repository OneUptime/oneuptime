import { hasSameThreadOrder } from "./PostmortemCommentThreads";
import PostmortemCommentsPanel, {
  HIDE_COMMENTS,
  SHOW_COMMENTS,
} from "./PostmortemCommentsPanel";
import {
  getNoteSummary,
  getStructuredTemplateBlocks,
  getTimelineTable,
  PostmortemTimelineEvent,
} from "./PostmortemDocumentContent";
import PostmortemHistoryModal from "./PostmortemHistoryModal";
import PostmortemKeyFactsStrip, {
  getShownPostmortemKeyFacts,
  ShownPostmortemKeyFact,
} from "./PostmortemKeyFactsStrip";
import { PostmortemPrintout } from "./PostmortemPrintout";
import {
  getPostmortemSlashCommands,
  STANDARD_SECTIONS,
} from "./PostmortemSlashCommands";
import usePostmortemComments, {
  PostmortemCommentsState,
} from "./usePostmortemComments";
import usePostmortemDocumentSession, {
  getPersonColor,
  PostmortemDocumentSessionState,
} from "./usePostmortemDocumentSession";
import usePostmortemFullScreen, {
  getReadingAnchor,
  PostmortemFullScreen,
} from "./usePostmortemFullScreen";
import usePostmortemPrinting, {
  PostmortemPrinting,
} from "./usePostmortemPrinting";
import {
  PostmortemIncidentFacts,
  PostmortemIncidentNote,
  readIncidentNotes,
} from "./usePostmortemIncidentFacts";
import PostmortemMoreMenu, {
  APPLY_TEMPLATE,
  EXIT_FULL_SCREEN,
  FULL_SCREEN,
  INSERT_INCIDENT_TIMELINE,
} from "../PostmortemMoreMenu";
import {
  GENERATE_WITH_AI,
  POSTMORTEM_EMPTY_TITLE,
} from "../PostmortemEmptyState";
import {
  PostmortemTemplateOption,
  toAITemplates,
} from "../PostmortemTemplates";
import ApplyPostmortemTemplateModal from "../ApplyPostmortemTemplateModal";
import useAiOffered from "../../../Utils/UseAiOffered";
import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";
import IncidentPostmortemVersion from "Common/Models/DatabaseModels/IncidentPostmortemVersion";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import PostmortemVersionKind from "Common/Types/Incident/PostmortemVersionKind";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import { POSTMORTEM_TEMPLATES } from "Common/UI/Components/AI/AITemplates";
import GenerateFromAIModal, {
  GenerateAIRequestData,
} from "Common/UI/Components/AI/GenerateFromAIModal";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import {
  CommentRequest,
  ComponentProps as EditorProps,
} from "Common/UI/Components/CollaborativeEditor/CollaborativeEditor";
import {
  CollaborativeEditorContent as JSONContent,
  CollaborativeEditorInstance as Editor,
  MentionCandidate,
  SlashCommandItem,
} from "Common/UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import {
  removeCommentThread,
  removeStalePendingComments,
  replaceCommentThread,
  revealCommentThread,
} from "Common/UI/Components/CollaborativeEditor/CommentMarks";
import DocumentSyncSession, {
  DocumentSyncPerson,
  DocumentSyncState,
} from "Common/UI/Components/CollaborativeEditor/DocumentSyncSession";
import {
  DocumentPeople,
  DocumentPerson,
  DocumentSaveStatus,
  NOT_AVAILABLE_NOTE,
  useDocumentPeople,
  useDocumentSyncState,
  VIEW_ONLY_NOTE,
} from "Common/UI/Components/CollaborativeEditor/DocumentPresence";
import LazyCollaborativeEditor, {
  CollaborativeEditorSkeleton,
} from "Common/UI/Components/CollaborativeEditor/LazyCollaborativeEditor";
import ErrorLine from "Common/UI/Components/ErrorMessage/ErrorLine";
import LazyMarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { getPeoplePickerKindDefinition } from "Common/UI/Components/PeoplePicker/PeoplePickerKinds";
import {
  PeoplePickerKind,
  PeoplePickerOption,
} from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Clipboard from "Common/UI/Utils/Clipboard";
import downloadFile from "Common/UI/Utils/DownloadFile";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { PAGE_DOCK_END_CLASS_NAME } from "Common/UI/Utils/PageDock";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { withProductText } from "Common/UI/Utils/ProductText";
import Toast from "Common/UI/Utils/Toast";
import UserUtil from "Common/UI/Utils/User";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  formatInline,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { PostmortemDocumentRefusal } from "Common/Types/Realtime/PostmortemDocumentMessages";
import { markdownToDocument } from "Common/Utils/CollaborativeDocument/MarkdownToDocument";
import { DocumentNode } from "Common/Utils/CollaborativeDocument/DocumentJson";
import {
  yDocToDocument,
  yDocToMarkdown,
} from "Common/Utils/CollaborativeDocument/DocumentYjs";
import { recordNameInSentence } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * AN INCIDENT'S POSTMORTEM, WRITTEN TOGETHER (#12070).
 *
 * One card, the postmortem's own page: where it stands and who owns it; the
 * facts it is written from, read off the incident (#12075); then the
 * document itself, which everyone with the page open writes at once - each
 * edit shows for the others as it is typed, with their cursors and names
 * (#12071) - and, beside it on a wide screen, under it otherwise, its
 * discussion: comments on its words or on all of it, @mentions, replies,
 * Resolve (#12073, #12074). Beside it, the discussion stays in view and
 * follows what is being read (#16271). Who else is here and whether every edit is
 * saved are in the card's header, with its Version History (#12076) and ⋯:
 * the incident's timeline, a template or an AI draft, and Markdown to copy
 * or download (#12072).
 *
 * Full Screen, beside Comments, puts the card alone over the whole window
 * (#12705): its header becomes a bar over it that keeps who is here, the
 * saving, Comments and ⋯ in view, and names the incident; the discussion
 * sits beside the postmortem from a laptop's width. It is the same card -
 * one tree, whose classes change - so the
 * editor and everything in it, and a comment half written, go in and come
 * out as they are (usePostmortemFullScreen).
 *
 * A template, an AI draft or a restored version replaces what the
 * postmortem says for everyone writing it: asked first when it says
 * anything, and what it said is kept as a version before it is replaced.
 */

export const POSTMORTEM_TITLE: string = translationKey("Postmortem");

export const EDITOR_LABEL: string = translationKey("Postmortem document");
export const EDITOR_PLACEHOLDER: string = translationKey(
  "Write what happened, why, and what changes now. Type / for blocks, @ to mention someone.",
);
export const START_WITH: string = translationKey("Start with");
export const REPLACE_POSTMORTEM_TITLE: string = translationKey(
  "Replace the Postmortem?",
);
export const REPLACE_POSTMORTEM_DESCRIPTION: string = translationKey(
  "Everyone writing it sees the postmortem replaced at once. What it says now is kept in its version history, so it can be restored.",
);
export const REPLACE: string = translationKey("Replace");
export const COPIED_AS_MARKDOWN: string = translationKey(
  "Postmortem copied as Markdown",
);
export const NOT_COPIED: string = translationKey(
  "The postmortem could not be copied. Select it and copy it instead.",
);
export const VERSION_RESTORED: string = translationKey("Version restored");
export const NO_TIMELINE_TO_INSERT: string = translationKey(
  "The incident has no timeline to insert yet.",
);
export const TIMELINE_TIME: string = translationKey("Time");
export const TIMELINE_EVENT: string = translationKey("Event");
export const TIMELINE_STATE_EVENT: string =
  translationKey("Moved to {{state}}");
export const TIMELINE_INTERNAL_NOTE_EVENT: string = translationKey(
  "Private note: {{note}}",
);
export const TIMELINE_PUBLIC_NOTE_EVENT: string = translationKey(
  "Public note: {{note}}",
);
export const SHOWING_LAST_SAVED: string = translationKey(
  "Connecting to the live postmortem. This is how it read when last saved.",
);
export const POSTMORTEM_NOT_REPLACED: string = translationKey(
  "The postmortem was not replaced.",
);
export const TIMELINE_NOT_INSERTED: string = translationKey(
  "The incident's timeline was not inserted.",
);
// The full-screen view's name, for a screen reader: what the region is.
export const FULL_SCREEN_POSTMORTEM: string = translationKey(
  "Full-screen postmortem",
);

export const POSTMORTEM_SLOT_TEST_ID: string = "postmortem-slot";
export const POSTMORTEM_VIEW_TEST_ID: string = "postmortem-view";
export const POSTMORTEM_SCROLLER_TEST_ID: string = "postmortem-scroller";
export const POSTMORTEM_FULL_SCREEN_BAR_TEST_ID: string =
  "postmortem-full-screen-bar";
export const POSTMORTEM_FULL_SCREEN_BUTTON_TEST_ID: string =
  "postmortem-full-screen";
export const POSTMORTEM_EXIT_FULL_SCREEN_BUTTON_TEST_ID: string =
  "postmortem-exit-full-screen";

/*
 * Full screen (#12705): over the whole window, above the Dashboard's header
 * and menus (z-40, below the menus and dialogs drawn over it), stopping
 * short of Ask AI docked at the end of the window - a column of its bar and,
 * under it, the postmortem, which scrolls by itself while the page behind
 * stays still.
 */
export const POSTMORTEM_FULL_SCREEN_VIEW_CLASS_NAME: string = `fixed inset-0 ${PAGE_DOCK_END_CLASS_NAME} z-40 flex flex-col focus:outline-none`;

// Its bar: one line of a fixed height, whatever it holds, so the comments can stay in view under it.
export const POSTMORTEM_FULL_SCREEN_BAR_CLASS_NAME: string =
  "flex h-16 shrink-0 items-center gap-3 border-b border-gray-200 bg-white px-3 md:px-6";

export const POSTMORTEM_FULL_SCREEN_TITLE_CLASS_NAME: string =
  "truncate text-base font-semibold leading-6 text-gray-900";

export const POSTMORTEM_FULL_SCREEN_SCROLLER_CLASS_NAME: string =
  "min-h-0 flex-1 overflow-y-auto overscroll-contain";

/*
 * The card in the middle of the window, as wide as what it holds: a line of
 * reading length (max-w-3xl, 48rem) with the card's padding (3rem) and the
 * window's (3rem) around it - and, while the comments are open beside it
 * from a laptop's width (lg), their column (20rem) and the gap before it
 * (2rem). 24px above the card; under it, the card's own gap (mb-5) and 4px.
 */
export const POSTMORTEM_FULL_SCREEN_PAGE_CLASS_NAME: string =
  "mx-auto w-full max-w-[54rem] px-3 pb-1 pt-6 md:px-6";

export const POSTMORTEM_FULL_SCREEN_PAGE_WITH_COMMENTS_CLASS_NAME: string =
  "mx-auto w-full max-w-[54rem] px-3 pb-1 pt-6 md:px-6 lg:max-w-[76rem]";

/*
 * The postmortem and its discussion: one under the other, and side by side
 * on a wide screen (xl), where the page beside its side menu has the room.
 * Full screen, the window's whole width is theirs: side by side from a
 * laptop's (lg).
 */
export const POSTMORTEM_COLUMNS_CLASS_NAME: string =
  "grid gap-8 xl:grid-cols-[minmax(0,1fr)_20rem]";

export const POSTMORTEM_FULL_SCREEN_COLUMNS_CLASS_NAME: string =
  "grid gap-8 lg:grid-cols-[minmax(0,1fr)_20rem]";

// The discussion's column: its rule between it and the postmortem, on the side the postmortem is.
export const POSTMORTEM_COMMENTS_COLUMN_CLASS_NAME: string =
  "min-w-0 border-t border-gray-100 pt-6 xl:border-s xl:border-t-0 xl:ps-6 xl:pt-0";

export const POSTMORTEM_FULL_SCREEN_COMMENTS_COLUMN_CLASS_NAME: string =
  "min-w-0 border-t border-gray-100 pt-6 lg:border-s lg:border-t-0 lg:ps-6 lg:pt-0";

/*
 * Beside a long postmortem the discussion stays in view as it scrolls, 24px
 * under what covers the top - the page's header (--app-header-height, as
 * the side menu does), or the full-screen view's bar (4rem) - and as tall
 * as the window lets it be with 24px under it too. Its threads scroll in it
 * by themselves, along with the postmortem (PostmortemCommentsPanel): 200
 * of them in a column as long as they are ran far past the postmortem, and
 * were beside other words than theirs all the way down (#16271).
 */
export const POSTMORTEM_COMMENTS_IN_VIEW_CLASS_NAME: string =
  "flex min-w-0 flex-col xl:sticky xl:top-[calc(var(--app-header-height,0px)+1.5rem)] xl:max-h-[calc(100dvh-var(--app-header-height,0px)-3rem)]";

export const POSTMORTEM_FULL_SCREEN_COMMENTS_IN_VIEW_CLASS_NAME: string =
  "flex min-w-0 flex-col lg:sticky lg:top-6 lg:max-h-[calc(100dvh-7rem)]";

// How long the page waits for the live postmortem before showing it as last saved.
export const SLOW_TO_LOAD_MS: number = 8000;

// How long a replacement waits for the edits on their way, so its version has them.
export const WAIT_FOR_SAVE_MS: number = 3000;

// The refusals that keep the live postmortem from this page for good.
const LASTING_REFUSALS: Array<PostmortemDocumentRefusal> = [
  PostmortemDocumentRefusal.NotAuthorized,
  PostmortemDocumentRefusal.SsoRequired,
  PostmortemDocumentRefusal.InvalidRequest,
];

// Comment moderators: they may delete anyone's comment, as the server lets them.
const MODERATOR_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
];

export interface ComponentProps {
  incidentId: ObjectID;
  projectId: ObjectID | null;
  facts: PostmortemIncidentFacts;
  // Where it stands and who owns it: drawn first in the card.
  summary: ReactElement;
  // Writing the postmortem, as the incident's permissions allow it.
  writeGate: PermissionGateResult;
  privateRecordGate: (
    model: IncidentPostmortemComment | IncidentPostmortemVersion,
  ) => PermissionGateOptions | undefined;
  templates: Array<PostmortemTemplateOption>;
  // The postmortem as Markdown as it is written, for what reads it (its action items).
  onMarkdownChange?: ((markdown: string | null) => void) | undefined;
}

interface PendingComment {
  text: string;
  pendingThreadId: string | null;
}

interface PendingReplacement {
  markdown: string;
}

// Resolves once the edits made on the page are kept, or after `timeoutMs`.
export const waitUntilSaved: (
  session: DocumentSyncSession,
  timeoutMs: number,
) => Promise<void> = (
  session: DocumentSyncSession,
  timeoutMs: number,
): Promise<void> => {
  return new Promise<void>((resolve: () => void): void => {
    if (!session.getState().hasUnsavedChanges) {
      resolve();
      return;
    }

    let stop: () => void = (): void => {};
    const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
      stop();
      resolve();
    }, timeoutMs);

    stop = session.subscribe((state: DocumentSyncState): void => {
      if (!state.hasUnsavedChanges) {
        clearTimeout(timer);
        stop();
        resolve();
      }
    });
  });
};

const readCurrentPerson: () => DocumentSyncPerson | null =
  (): DocumentSyncPerson | null => {
    try {
      const userId: string = UserUtil.getUserId().toString().toLowerCase();

      if (!userId) {
        return null;
      }

      const name: string =
        UserUtil.getName().toString() || UserUtil.getEmail()?.toString() || "";

      return { id: userId, name: name, color: getPersonColor(userId) };
    } catch {
      return null;
    }
  };

const idOfComment: (comment: IncidentPostmortemComment) => string = (
  comment: IncidentPostmortemComment,
): string => {
  return String(comment._id || comment.id?.toString() || "").toLowerCase();
};

/*
 * A screen worked by touch: its keyboard is drawn on the screen, over half
 * of it, and opens only when the person taps where they write.
 */
const isTouchScreen: () => boolean = (): boolean => {
  return Boolean(
    typeof window !== "undefined" &&
      window.matchMedia &&
      window.matchMedia("(pointer: coarse)").matches,
  );
};

const PostmortemWorkspace: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  // A template's AI draft, offered while the project has OneUptime AI on.
  const isAiOffered: boolean = useAiOffered();
  // Words in the reader's language, where a string must come back.
  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };
  const person: DocumentSyncPerson | null = useMemo(readCurrentPerson, []);

  const documentSession: PostmortemDocumentSessionState =
    usePostmortemDocumentSession({
      projectId: props.projectId,
      incidentId: props.incidentId,
      person: person,
    });
  const session: DocumentSyncSession | null = documentSession.session;
  const syncState: DocumentSyncState | null = useDocumentSyncState(session);
  const people: Array<DocumentPerson> = useDocumentPeople(session);
  const comments: PostmortemCommentsState = usePostmortemComments({
    projectId: props.projectId,
    incidentId: props.incidentId,
  });

  const [editor, setEditor] = useState<Editor | null>(null);
  const [positions, setPositions] = useState<Map<string, number>>(
    new Map<string, number>(),
  );
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [pendingComment, setPendingComment] = useState<PendingComment | null>(
    null,
  );
  const [isShowingHistory, setIsShowingHistory] = useState<boolean>(false);
  const [isPickingTemplate, setIsPickingTemplate] = useState<boolean>(false);
  const [isGeneratingWithAI, setIsGeneratingWithAI] = useState<boolean>(false);
  const [pendingReplacement, setPendingReplacement] =
    useState<PendingReplacement | null>(null);
  const [isReplacing, setIsReplacing] = useState<boolean>(false);
  const [isSlowToLoad, setIsSlowToLoad] = useState<boolean>(false);
  /*
   * Whether the discussion is open beside the postmortem, as the reader
   * last left it with Comments: until then, open while threads are.
   */
  const [commentsChoice, setCommentsChoice] = useState<boolean | null>(null);
  const hasClearedStalePending: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const onMarkdownChange: ComponentProps["onMarkdownChange"] =
    props.onMarkdownChange;

  useEffect(() => {
    onMarkdownChange?.(documentSession.markdown);
  }, [documentSession.markdown]);

  // The live postmortem slow to come: the page shows it as last saved meanwhile.
  useEffect(() => {
    if (syncState?.hasLoaded) {
      setIsSlowToLoad(false);
      return;
    }

    const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
      setIsSlowToLoad(true);
    }, SLOW_TO_LOAD_MS);

    return (): void => {
      clearTimeout(timer);
    };
  }, [syncState?.hasLoaded]);

  const canEdit: boolean = Boolean(syncState?.hasLoaded && syncState.canEdit);

  // Pending comments nobody finished, from pages closed while one was written.
  useEffect(() => {
    if (!editor || !canEdit || hasClearedStalePending.current) {
      return;
    }

    hasClearedStalePending.current = true;
    removeStalePendingComments(editor, Date.now());
  }, [editor, canEdit]);

  /*
   * What may be done to the postmortem's words: the incident's permissions,
   * and what the server said when the page joined - a private incident's
   * postmortem, say, may be read and not written.
   */
  const documentGate: PermissionGateResult =
    !syncState?.hasLoaded || syncState.canEdit
      ? props.writeGate
      : {
          isAllowed: false,
          disabledReason: props.writeGate.disabledReason || VIEW_ONLY_NOTE,
        };
  const isDocumentWritable: boolean = canEdit && documentGate.isAllowed;

  const commentModel: IncidentPostmortemComment = useMemo(() => {
    return new IncidentPostmortemComment();
  }, []);
  const versionModel: IncidentPostmortemVersion = useMemo(() => {
    return new IncidentPostmortemVersion();
  }, []);
  const canComment: boolean = PermissionGate.check(
    commentModel,
    ModelAction.Create,
    props.privateRecordGate(commentModel),
  ).isAllowed;
  const canResolve: boolean = PermissionGate.check(
    commentModel,
    ModelAction.Update,
    props.privateRecordGate(commentModel),
  ).isAllowed;
  const canSaveVersion: boolean = PermissionGate.check(
    versionModel,
    ModelAction.Create,
    props.privateRecordGate(versionModel),
  ).isAllowed;
  const isModerator: boolean = PermissionGate.holdsAnyOf(
    MODERATOR_PERMISSIONS,
    props.privateRecordGate(commentModel),
  );

  const openThreadIds: Array<string> = useMemo((): Array<string> => {
    const ids: Array<string> = comments.comments
      .filter((comment: IncidentPostmortemComment): boolean => {
        return !comment.threadId && !comment.isResolved;
      })
      .map(idOfComment);

    if (pendingComment?.pendingThreadId) {
      ids.push(pendingComment.pendingThreadId);
    }

    return ids;
  }, [comments.comments, pendingComment?.pendingThreadId]);

  const openThreadCount: number = comments.comments.filter(
    (comment: IncidentPostmortemComment): boolean => {
      return !comment.threadId && !comment.isResolved;
    },
  ).length;
  const isCommentsOpen: boolean =
    Boolean(pendingComment) ||
    (commentsChoice === null ? openThreadCount > 0 : commentsChoice);

  // Full screen (#12705): the card's place on the page, the view over the window, what scrolls in it.
  const slotRef: React.RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const viewRef: React.RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const scrollerRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const documentRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  const fullScreen: PostmortemFullScreen = usePostmortemFullScreen({
    viewRef: viewRef,
    scrollerRef: scrollerRef,
    slotRef: slotRef,
    // The postmortem's words being read stay where they were on the screen.
    getAnchor: (readingTop: number): HTMLElement | null => {
      return getReadingAnchor(documentRef.current, readingTop);
    },
    /*
     * The caret back where it was, for someone who may write: Full Screen is
     * for writing. Without scrolling to it - the words being read stay in
     * view; typing brings the caret into view. Not on a touch screen, where
     * it would open the keyboard over the postmortem they came to read.
     */
    focusOnOpen: (): boolean => {
      if (!editor || editor.isDestroyed || !isDocumentWritable) {
        return false;
      }

      if (isTouchScreen()) {
        return false;
      }

      editor.commands.focus(null, { scrollIntoView: false });
      return true;
    },
    getToggle: (): HTMLElement | null => {
      return (
        viewRef.current?.querySelector<HTMLElement>(
          `[data-testid="${POSTMORTEM_FULL_SCREEN_BUTTON_TEST_ID}"]`,
        ) || null
      );
    },
  });
  const isFullScreen: boolean = fullScreen.isFullScreen;

  const getMarkdown: () => string = (): string => {
    if (session && syncState?.hasLoaded) {
      return yDocToMarkdown(session.document);
    }

    return props.facts.incident?.postmortemNote || "";
  };

  // What the postmortem says, as data: from where getMarkdown reads it.
  const getDocument: () => DocumentNode = (): DocumentNode => {
    if (session && syncState?.hasLoaded) {
      return yDocToDocument(session.document);
    }

    return markdownToDocument(props.facts.incident?.postmortemNote || "");
  };

  // The incident's number as it is named: "INC-42", or "#42".
  const incidentNumber: string =
    props.facts.incident?.incidentNumberWithPrefix ||
    (props.facts.incident?.incidentNumber
      ? `#${props.facts.incident.incidentNumber}`
      : "");

  /*
   * The postmortem printed, or saved as a PDF (#13585): what it says when it
   * prints, under the incident's name and the facts above it on its card.
   */
  const printing: PostmortemPrinting = usePostmortemPrinting(
    (): PostmortemPrintout => {
      const postmortem: string = translate(POSTMORTEM_TITLE);
      const incidentTitle: string = props.facts.incident?.title?.trim() || "";
      const isWritten: (part: string) => boolean = (part: string): boolean => {
        return part.trim() !== "";
      };

      return {
        eyebrow: formatInline(
          [postmortem, incidentNumber].filter(isWritten),
          translator,
        ),
        title: incidentTitle || incidentNumber || postmortem,
        facts: getShownPostmortemKeyFacts({
          facts: props.facts,
          translator: translator,
        }).map((fact: ShownPostmortemKeyFact) => {
          return {
            id: fact.id,
            label: translate(fact.label),
            value: fact.text,
            color: fact.color?.toString(),
          };
        }),
        document: getDocument(),
        emptyText: translate(POSTMORTEM_EMPTY_TITLE),
        documentTitle: formatInline(
          [postmortem, incidentNumber, incidentTitle].filter(isWritten),
          translator,
        ),
      };
    },
  );

  const showError: (whatFailed: string, err: unknown) => void = (
    whatFailed: string,
    err: unknown,
  ): void => {
    Toast.error(translate(whatFailed), {
      description: <ErrorLine message={API.getFriendlyMessage(err)} />,
    });
  };

  const getMentionCandidates: (
    query: string,
  ) => Promise<Array<MentionCandidate>> = useCallback(
    async (query: string): Promise<Array<MentionCandidate>> => {
      if (!props.projectId) {
        return [];
      }

      const options: Array<PeoplePickerOption> =
        await getPeoplePickerKindDefinition(PeoplePickerKind.User).search({
          projectId: props.projectId,
          searchText: query,
          limit: 8,
        });

      return options
        .filter((option: PeoplePickerOption): boolean => {
          return !option.isUnknown;
        })
        .map((option: PeoplePickerOption): MentionCandidate => {
          return {
            id: (option.userId || option.id).toLowerCase(),
            label: option.name,
            detail: option.description,
          };
        });
    },
    [props.projectId?.toString()],
  );

  // The incident's state changes and notes, oldest first, as a table.
  const insertTimeline: (target: Editor) => Promise<void> = async (
    target: Editor,
  ): Promise<void> => {
    try {
      const notes: Array<PostmortemIncidentNote> = await readIncidentNotes(
        props.incidentId,
      );
      const events: Array<PostmortemTimelineEvent> = [
        ...props.facts.timelines.map(
          (timeline: IncidentStateTimeline): PostmortemTimelineEvent => {
            return {
              at: new Date(timeline.startsAt!),
              text: translator.translateTemplate(TIMELINE_STATE_EVENT, {
                state: recordNameInSentence(
                  StateListType.IncidentState,
                  timeline.incidentState?.name,
                ),
              }),
            };
          },
        ),
        ...notes.map(
          (note: PostmortemIncidentNote): PostmortemTimelineEvent => {
            return {
              at: note.at,
              text: translator.translateTemplate(
                note.isPublic
                  ? TIMELINE_PUBLIC_NOTE_EVENT
                  : TIMELINE_INTERNAL_NOTE_EVENT,
                { note: getNoteSummary(note.note) },
              ),
            };
          },
        ),
      ];

      const table: ReturnType<typeof getTimelineTable> = getTimelineTable({
        events: events,
        timeHeading: translate(TIMELINE_TIME),
        eventHeading: translate(TIMELINE_EVENT),
        formatTime: (date: Date): string => {
          return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(date);
        },
      });

      if (!table) {
        Toast.info(translate(NO_TIMELINE_TO_INSERT));
        return;
      }

      target
        .chain()
        .focus()
        .insertContent(table as JSONContent)
        .run();
    } catch (err) {
      showError(TIMELINE_NOT_INSERTED, err);
    }
  };

  const insertSections: (target: Editor) => void = (target: Editor): void => {
    target
      .chain()
      .focus()
      .insertContent(
        getStructuredTemplateBlocks(translator) as Array<JSONContent>,
      )
      .run();
  };

  const slashItems: Array<SlashCommandItem> =
    useMemo((): Array<SlashCommandItem> => {
      return getPostmortemSlashCommands({
        insertTimeline: (target: Editor): void => {
          void insertTimeline(target);
        },
        insertSections: insertSections,
      });
    }, [props.facts.timelines, translator]);
  const slashItemsRef: React.MutableRefObject<Array<SlashCommandItem>> =
    useRef<Array<SlashCommandItem>>(slashItems);
  slashItemsRef.current = slashItems;

  /*
   * What the postmortem says, replaced for everyone writing it: what it said
   * before is kept as a version first, once the edits on their way are kept.
   */
  const replaceDocument: (markdown: string) => Promise<void> = async (
    markdown: string,
  ): Promise<void> => {
    if (!editor || !session) {
      return;
    }

    if (!editor.isEmpty) {
      await waitUntilSaved(session, WAIT_FOR_SAVE_MS);

      const version: IncidentPostmortemVersion =
        new IncidentPostmortemVersion();
      version.kind = PostmortemVersionKind.BeforeReplace;
      version.incidentId = props.incidentId;

      if (props.projectId) {
        version.projectId = props.projectId;
      }

      await ModelAPI.create({
        model: version,
        modelType: IncidentPostmortemVersion,
      });
    }

    editor
      .chain()
      .focus("start")
      .setContent(markdownToDocument(markdown) as JSONContent)
      .run();
  };

  // A template or a draft: put in at once while the postmortem is empty, else asked first.
  const offerReplacement: (markdown: string) => void = (
    markdown: string,
  ): void => {
    if (!markdown.trim()) {
      return;
    }

    if (editor && editor.isEmpty) {
      replaceDocument(markdown).catch((err: unknown): void => {
        showError(POSTMORTEM_NOT_REPLACED, err);
      });
      return;
    }

    setPendingReplacement({ markdown: markdown });
  };

  const generateWithAI: (
    data: GenerateAIRequestData,
  ) => Promise<string> = async (
    data: GenerateAIRequestData,
  ): Promise<string> => {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(
          APP_API_URL.toString() +
            `/incident/generate-postmortem-from-ai/${props.incidentId.toString()}`,
        ),
        data: { template: data.template },
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw new Error(API.getFriendlyMessage(response));
    }

    const note: string = (response.data as JSONObject)[
      "postmortemNote"
    ] as string;

    if (!note) {
      throw new Error("Failed to generate postmortem note with AI.");
    }

    return note;
  };

  const copyMarkdown: () => void = (): void => {
    Clipboard.copyToClipboard(getMarkdown())
      .then((isCopied: boolean): void => {
        if (isCopied) {
          Toast.success(translate(COPIED_AS_MARKDOWN));
        } else {
          Toast.error(translate(NOT_COPIED));
        }
      })
      .catch((): void => {
        Toast.error(translate(NOT_COPIED));
      });
  };

  const downloadMarkdown: () => void = (): void => {
    const number: number | undefined = props.facts.incident?.incidentNumber;

    downloadFile({
      content: getMarkdown(),
      filename: number
        ? `incident-${number}-postmortem.md`
        : `incident-${props.incidentId.toString()}-postmortem.md`,
      mimeType: "text/markdown;charset=utf-8;",
    });
  };

  // Words selected and Comment pressed: the panel opens a thread on them.
  const onComment: (request: CommentRequest) => void = (
    request: CommentRequest,
  ): void => {
    if (pendingComment?.pendingThreadId && editor) {
      removeCommentThread(editor, pendingComment.pendingThreadId);
    }

    setPendingComment({
      text: request.text,
      pendingThreadId: request.pendingThreadId,
    });
    setActiveThreadId(request.pendingThreadId);
  };

  // The thread's first comment saved (its id), or the comment given up (null).
  const onPendingCommentDone: (threadId: string | null) => void = (
    threadId: string | null,
  ): void => {
    const pending: PendingComment | null = pendingComment;
    setPendingComment(null);

    if (pending?.pendingThreadId && editor) {
      if (threadId) {
        replaceCommentThread(editor, pending.pendingThreadId, threadId);
      } else {
        removeCommentThread(editor, pending.pendingThreadId);
      }
    }

    setActiveThreadId(threadId);
  };

  const hasLoaded: boolean = Boolean(syncState?.hasLoaded);
  const refusal: PostmortemDocumentRefusal | null = syncState?.refusal || null;
  const isRefusedForGood: boolean = Boolean(
    !hasLoaded && refusal && LASTING_REFUSALS.includes(refusal),
  );
  const isEmpty: boolean =
    hasLoaded &&
    documentSession.markdown !== null &&
    documentSession.markdown.trim() === "";
  const hasTemplates: boolean = props.templates.length > 0;

  const editorProps: EditorProps | null =
    session && person && hasLoaded
      ? {
          session: session,
          user: { name: person.name, color: person.color },
          isEditable: isDocumentWritable,
          ariaLabel: EDITOR_LABEL,
          placeholder: EDITOR_PLACEHOLDER,
          getMentionCandidates: getMentionCandidates,
          getSlashItems: (): Array<SlashCommandItem> => {
            return slashItemsRef.current;
          },
          openThreadIds: openThreadIds,
          activeThreadId: activeThreadId,
          onComment: canComment ? onComment : undefined,
          onThreadClicked: (threadId: string): void => {
            setActiveThreadId(threadId);
            setCommentsChoice(true);
          },
          // A press elsewhere lets the open thread go - not one being written, whose words stay marked.
          onPressAwayFromThreads: (): void => {
            setActiveThreadId(pendingComment?.pendingThreadId || null);
          },
          onEditor: setEditor,
          // Every letter typed moves the words after it: the discussion is drawn again only for a new order.
          onCommentPositionsChange: (next: Map<string, number>): void => {
            setPositions(
              (current: Map<string, number>): Map<string, number> => {
                return hasSameThreadOrder(current, next) ? current : next;
              },
            );
          },
          // Escape in the postmortem leaves full screen, when no list of the editor's took it.
          onEscape: fullScreen.onEditorEscape,
        }
      : null;

  // Who else has it open, and whether every edit is kept: in the card's header, or its bar full screen.
  const presence: ReactElement = (
    <div className="flex shrink-0 items-center gap-3">
      <DocumentPeople people={people} />
      {syncState ? <DocumentSaveStatus state={syncState} /> : <></>}
    </div>
  );

  const commentsToggle: ReactElement = (
    <Button
      key="postmortem-comments-toggle"
      title={
        openThreadCount > 0
          ? translator.formatNumber(openThreadCount)
          : undefined
      }
      isTitleTranslated={true}
      icon={IconProp.ChatBubbleLeftRight}
      buttonStyle={ButtonStyleType.NORMAL}
      ariaLabel={translate(isCommentsOpen ? HIDE_COMMENTS : SHOW_COMMENTS)}
      isAriaLabelTranslated={true}
      tooltip={isCommentsOpen ? HIDE_COMMENTS : SHOW_COMMENTS}
      ariaExpanded={isCommentsOpen}
      ariaControls="postmortem-comments"
      onClick={(): void => {
        setCommentsChoice(!isCommentsOpen);
      }}
      dataTestId="postmortem-comments-toggle"
    />
  );

  const moreMenu: ReactElement = (
    <PostmortemMoreMenu
      key="postmortem-more-menu"
      writeGate={
        isDocumentWritable
          ? documentGate
          : { ...documentGate, isAllowed: false }
      }
      hasTemplates={hasTemplates}
      isAiOffered={isAiOffered}
      onApplyTemplate={(): void => {
        setIsPickingTemplate(true);
      }}
      onGenerateWithAI={(): void => {
        setIsGeneratingWithAI(true);
      }}
      onInsertTimeline={
        props.facts.timelines.length > 0
          ? (): void => {
              if (editor) {
                void insertTimeline(editor);
              }
            }
          : undefined
      }
      onOpenHistory={(): void => {
        setIsShowingHistory(true);
      }}
      onCopyMarkdown={copyMarkdown}
      onDownloadMarkdown={downloadMarkdown}
      onPrint={printing.print}
      isFullScreen={isFullScreen}
      onToggleFullScreen={isFullScreen ? fullScreen.exit : fullScreen.enter}
    />
  );

  /*
   * Full Screen, a square like the ⋯ beside it, as the dashboards' is; its
   * words are in the ⋯ too. Full screen, the way back says its words - Exit
   * Full Screen, with the Escape that does the same - in its place.
   */
  const fullScreenToggle: ReactElement = isFullScreen ? (
    <Button
      key="postmortem-exit-full-screen"
      title={EXIT_FULL_SCREEN}
      icon={IconProp.Collapse}
      buttonStyle={ButtonStyleType.NORMAL}
      shortcutHint="Esc"
      ariaKeyShortcuts="Escape"
      isTitleHiddenOnPhone={true}
      onClick={fullScreen.exit}
      dataTestId={POSTMORTEM_EXIT_FULL_SCREEN_BUTTON_TEST_ID}
    />
  ) : (
    <Button
      key="postmortem-full-screen"
      icon={IconProp.Expand}
      buttonStyle={ButtonStyleType.NORMAL}
      ariaLabel={FULL_SCREEN}
      tooltip={FULL_SCREEN}
      onClick={fullScreen.enter}
      dataTestId={POSTMORTEM_FULL_SCREEN_BUTTON_TEST_ID}
    />
  );

  // The incident it is the postmortem of, named in the bar while the page's own header is out of sight.
  const incidentName: string = formatInline(
    [incidentNumber, props.facts.incident?.title || ""].filter(
      (part: string): boolean => {
        return part.trim() !== "";
      },
    ),
    translator,
  );

  // The card's header, full screen: one bar over the postmortem, the incident named in it.
  const renderFullScreenBar: () => ReactElement = (): ReactElement => {
    return (
      <div
        className={POSTMORTEM_FULL_SCREEN_BAR_CLASS_NAME}
        data-testid={POSTMORTEM_FULL_SCREEN_BAR_TEST_ID}
      >
        <div className="min-w-0 flex-1">
          <h2
            className={withProductText(POSTMORTEM_FULL_SCREEN_TITLE_CLASS_NAME)}
          >
            {translate(POSTMORTEM_TITLE)}
          </h2>
          {incidentName ? (
            <p
              className="truncate text-xs text-gray-600"
              data-testid="postmortem-full-screen-incident"
            >
              {incidentName}
            </p>
          ) : (
            <></>
          )}
        </div>
        {presence}
        <div className="flex shrink-0 items-center gap-2">
          {commentsToggle}
          {fullScreenToggle}
          {moreMenu}
        </div>
      </div>
    );
  };

  const renderDocument: () => ReactElement = (): ReactElement => {
    if (editorProps) {
      return <LazyCollaborativeEditor {...editorProps} />;
    }

    const lastSaved: string = props.facts.incident?.postmortemNote || "";

    if (isRefusedForGood || isSlowToLoad) {
      return (
        <div data-testid="postmortem-last-saved">
          <p className="mb-3 text-sm text-gray-600">
            {translator.translateText(
              isRefusedForGood ? NOT_AVAILABLE_NOTE : SHOWING_LAST_SAVED,
            )}
          </p>
          {lastSaved.trim() ? (
            <div className="[&>div>*:first-child]:mt-0 [&>div>*:last-child]:mb-0">
              <LazyMarkdownViewer text={lastSaved} />
            </div>
          ) : (
            <></>
          )}
        </div>
      );
    }

    return <CollaborativeEditorSkeleton />;
  };

  const renderQuickStart: () => ReactElement = (): ReactElement => {
    if (!isEmpty || !isDocumentWritable || !editor) {
      return <></>;
    }

    return (
      <div
        className="flex flex-wrap items-center gap-2"
        data-testid="postmortem-quick-start"
      >
        <span className="mr-1 text-sm text-gray-600">
          {translator.translateText(START_WITH)}
        </span>
        <Button
          title={STANDARD_SECTIONS}
          icon={IconProp.DocumentText}
          buttonStyle={ButtonStyleType.NORMAL}
          buttonSize={ButtonSize.Small}
          onClick={(): void => {
            insertSections(editor);
          }}
          dataTestId="postmortem-start-sections"
        />
        {hasTemplates ? (
          <Button
            title={APPLY_TEMPLATE}
            icon={IconProp.Template}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            onClick={(): void => {
              setIsPickingTemplate(true);
            }}
            dataTestId="postmortem-start-template"
          />
        ) : (
          <></>
        )}
        {isAiOffered ? (
          <Button
            title={GENERATE_WITH_AI}
            icon={IconProp.Bolt}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            onClick={(): void => {
              setIsGeneratingWithAI(true);
            }}
            dataTestId="postmortem-start-ai"
          />
        ) : (
          <></>
        )}
        {props.facts.timelines.length > 0 ? (
          <Button
            title={INSERT_INCIDENT_TIMELINE}
            icon={IconProp.Clock}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            onClick={(): void => {
              void insertTimeline(editor);
            }}
            dataTestId="postmortem-start-timeline"
          />
        ) : (
          <></>
        )}
      </div>
    );
  };

  return (
    <>
      {/*
       * One box, the page's column or the whole window: going full screen
       * and back changes only how it is drawn, so the editor, its live
       * document and a comment half written stay as they are. Its place on
       * the page keeps the card's height while the view covers it, so the
       * page behind does not move. No box of its own on the page: the
       * card's gap under it meets the next card's, as it always has.
       */}
      <div
        ref={slotRef}
        style={
          isFullScreen && fullScreen.slotHeight !== null
            ? { height: fullScreen.slotHeight }
            : undefined
        }
        data-testid={POSTMORTEM_SLOT_TEST_ID}
      >
        <div
          ref={viewRef}
          className={
            isFullScreen ? POSTMORTEM_FULL_SCREEN_VIEW_CLASS_NAME : undefined
          }
          style={
            isFullScreen
              ? { background: "var(--ou-background-primary, #f8f9fb)" }
              : undefined
          }
          role={isFullScreen ? "region" : undefined}
          aria-label={
            isFullScreen ? translate(FULL_SCREEN_POSTMORTEM) : undefined
          }
          tabIndex={isFullScreen ? -1 : undefined}
          data-testid={POSTMORTEM_VIEW_TEST_ID}
          data-full-screen={isFullScreen ? "true" : "false"}
        >
          {isFullScreen ? renderFullScreenBar() : <></>}
          <div
            ref={scrollerRef}
            className={
              isFullScreen
                ? POSTMORTEM_FULL_SCREEN_SCROLLER_CLASS_NAME
                : undefined
            }
            data-testid={POSTMORTEM_SCROLLER_TEST_ID}
          >
            <div
              className={
                isFullScreen
                  ? isCommentsOpen
                    ? POSTMORTEM_FULL_SCREEN_PAGE_WITH_COMMENTS_CLASS_NAME
                    : POSTMORTEM_FULL_SCREEN_PAGE_CLASS_NAME
                  : undefined
              }
            >
              <Card
                title={POSTMORTEM_TITLE}
                rightElement={presence}
                buttons={[commentsToggle, fullScreenToggle, moreMenu]}
                id="incident-postmortem"
                // Full screen, its header is the bar over it.
                isHeaderHidden={isFullScreen}
                bodyClassName={isFullScreen ? "pt-6" : undefined}
              >
                <div className="space-y-6" data-testid="postmortem-workspace">
                  {/*
                   * Where it stands, who owns it and the facts it is written from,
                   * as one band of properties over the postmortem.
                   */}
                  <div
                    className="space-y-4"
                    data-testid="postmortem-properties"
                  >
                    {props.summary}
                    <PostmortemKeyFactsStrip facts={props.facts} />
                  </div>
                  <div
                    className={`border-t border-gray-100 pt-6 ${
                      isCommentsOpen
                        ? isFullScreen
                          ? POSTMORTEM_FULL_SCREEN_COLUMNS_CLASS_NAME
                          : POSTMORTEM_COLUMNS_CLASS_NAME
                        : ""
                    }`}
                  >
                    {/* A line of reading length, whatever the window's width. */}
                    <div
                      ref={documentRef}
                      className="min-w-0 max-w-3xl space-y-4"
                      data-testid="postmortem-document"
                    >
                      {renderDocument()}
                      {renderQuickStart()}
                    </div>
                    {isCommentsOpen ? (
                      <div
                        className={
                          isFullScreen
                            ? POSTMORTEM_FULL_SCREEN_COMMENTS_COLUMN_CLASS_NAME
                            : POSTMORTEM_COMMENTS_COLUMN_CLASS_NAME
                        }
                      >
                        <div
                          id="postmortem-comments"
                          className={
                            isFullScreen
                              ? POSTMORTEM_FULL_SCREEN_COMMENTS_IN_VIEW_CLASS_NAME
                              : POSTMORTEM_COMMENTS_IN_VIEW_CLASS_NAME
                          }
                        >
                          <PostmortemCommentsPanel
                            documentRef={documentRef}
                            isFullScreen={isFullScreen}
                            scrollerRef={scrollerRef}
                            onClose={(): void => {
                              setCommentsChoice(false);

                              if (pendingComment) {
                                onPendingCommentDone(null);
                              }
                            }}
                            incidentId={props.incidentId}
                            projectId={props.projectId || new ObjectID("")}
                            comments={comments}
                            positions={positions}
                            activeThreadId={activeThreadId}
                            onSelectThread={(threadId: string | null): void => {
                              setActiveThreadId(threadId);

                              if (threadId && editor) {
                                revealCommentThread(editor, threadId);
                              }
                            }}
                            pendingQuote={
                              pendingComment
                                ? { text: pendingComment.text }
                                : null
                            }
                            onPendingQuoteDone={onPendingCommentDone}
                            canComment={canComment}
                            canResolve={canResolve}
                            isModerator={isModerator}
                            currentUserId={person?.id || null}
                            getMentionCandidates={getMentionCandidates}
                          />
                        </div>
                      </div>
                    ) : (
                      <></>
                    )}
                  </div>
                </div>
              </Card>
            </div>
          </div>
        </div>
      </div>

      {isShowingHistory && props.projectId ? (
        <PostmortemHistoryModal
          projectId={props.projectId}
          incidentId={props.incidentId}
          getCurrentMarkdown={getMarkdown}
          canSave={canSaveVersion}
          canRestore={isDocumentWritable && canSaveVersion}
          onRestore={async (
            version: IncidentPostmortemVersion,
          ): Promise<void> => {
            await replaceDocument(version.markdown || "");
            setIsShowingHistory(false);
            Toast.success(translate(VERSION_RESTORED));
          }}
          onClose={(): void => {
            setIsShowingHistory(false);
          }}
        />
      ) : (
        <></>
      )}

      {isPickingTemplate && hasTemplates ? (
        <ApplyPostmortemTemplateModal
          name="Incident > Apply Postmortem Template"
          templates={props.templates}
          onPick={(template: PostmortemTemplateOption): void => {
            setIsPickingTemplate(false);
            offerReplacement(template.note);
          }}
          onClose={(): void => {
            setIsPickingTemplate(false);
          }}
        />
      ) : (
        <></>
      )}

      {isGeneratingWithAI ? (
        <GenerateFromAIModal
          title="Generate Postmortem with AI"
          description="AI will analyze the incident data, timeline, notes, and channel discussions to generate a comprehensive postmortem."
          onClose={(): void => {
            setIsGeneratingWithAI(false);
          }}
          onGenerate={generateWithAI}
          onSuccess={(generated: string): void => {
            setIsGeneratingWithAI(false);
            offerReplacement(generated);
          }}
          templates={[
            ...POSTMORTEM_TEMPLATES,
            ...toAITemplates(props.templates),
          ]}
        />
      ) : (
        <></>
      )}

      {pendingReplacement ? (
        <ConfirmModal
          title={REPLACE_POSTMORTEM_TITLE}
          description={REPLACE_POSTMORTEM_DESCRIPTION}
          submitButtonText={REPLACE}
          submitButtonType={ButtonStyleType.DANGER}
          isLoading={isReplacing}
          onClose={(): void => {
            setPendingReplacement(null);
          }}
          onSubmit={(): void => {
            setIsReplacing(true);
            replaceDocument(pendingReplacement.markdown)
              .then((): void => {
                setPendingReplacement(null);
              })
              .catch((err: unknown): void => {
                setPendingReplacement(null);
                showError(POSTMORTEM_NOT_REPLACED, err);
              })
              .finally((): void => {
                setIsReplacing(false);
              });
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default PostmortemWorkspace;

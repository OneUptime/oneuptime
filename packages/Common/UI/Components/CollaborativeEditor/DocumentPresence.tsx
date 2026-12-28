import DocumentSyncSession, {
  DocumentSyncState,
  DocumentSyncStatus,
} from "./DocumentSyncSession";
import Icon from "../Icon/Icon";
import PeopleAvatar from "../PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "../PeoplePicker/PeoplePickerTypes";
import Tooltip from "../Tooltip/Tooltip";
import IconProp from "../../../Types/Icon/IconProp";
import { PostmortemDocumentRefusal } from "../../../Types/Realtime/PostmortemDocumentMessages";
import useTranslator from "../../Utils/UseTranslator";
import { translationKey, Translator } from "../../Utils/TranslateTemplate";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHO IS IN A DOCUMENT WRITTEN TOGETHER, AND WHETHER WHAT IS WRITTEN IS SAVED
 * (#12072).
 *
 *   - DocumentPeople: everyone else with the document open now, each by
 *     their avatar ringed in the colour of their cursor, their name on
 *     hover; five at most, then how many more.
 *   - DocumentSaveStatus: Saved, Saving…, Offline (what is written syncs on
 *     reconnecting), Connecting…, or why it cannot be changed - nothing to
 *     press, said where the title is.
 */

export interface DocumentPerson {
  id: string;
  name: string;
  color: string;
  // Their awareness client: one person may have the document open twice.
  clientId: number;
}

export const OFFLINE_NOTE: string = translationKey(
  "Your edits are kept here and sync when you are back online.",
);
export const VIEW_ONLY: string = translationKey("View only");
export const VIEW_ONLY_NOTE: string = translationKey(
  "You can read this postmortem, but not change it.",
);
export const TOO_LARGE_NOTE: string = translationKey(
  "This postmortem is too large to keep editing. Remove some of it to save again.",
);
export const NOT_SAVED_NO_LONGER_EDITABLE_NOTE: string = translationKey(
  "You can no longer change this postmortem, so your latest edits were not saved.",
);
export const NOT_AVAILABLE: string = translationKey("Not available");
export const NOT_AVAILABLE_NOTE: string = translationKey(
  "You no longer have access to this postmortem.",
);
export const PEOPLE_HERE: string = translationKey("People editing this now");

// The people in a session other than this page, each person once.
export const getOtherPeople: (
  session: DocumentSyncSession,
) => Array<DocumentPerson> = (
  session: DocumentSyncSession,
): Array<DocumentPerson> => {
  const people: Array<DocumentPerson> = [];
  const seen: Set<string> = new Set<string>();
  const ownId: string | undefined = (
    session.awareness.getLocalState()?.["user"] as { id?: string } | undefined
  )?.id;

  for (const [clientId, state] of session.awareness.getStates()) {
    if (clientId === session.document.clientID) {
      continue;
    }

    const user: { id?: unknown; name?: unknown; color?: unknown } | undefined =
      state?.["user"] as
        | { id?: unknown; name?: unknown; color?: unknown }
        | undefined;

    if (!user || typeof user.id !== "string" || seen.has(user.id)) {
      continue;
    }

    // The same person in another tab is still themselves, not someone else.
    if (ownId && user.id === ownId) {
      continue;
    }

    seen.add(user.id);
    people.push({
      id: user.id,
      name: typeof user.name === "string" ? user.name : "",
      color: typeof user.color === "string" ? user.color : "#6366f1",
      clientId: clientId,
    });
  }

  return people.sort((a: DocumentPerson, b: DocumentPerson): number => {
    return a.name.localeCompare(b.name);
  });
};

export const useDocumentPeople: (
  session: DocumentSyncSession | null,
) => Array<DocumentPerson> = (
  session: DocumentSyncSession | null,
): Array<DocumentPerson> => {
  const [people, setPeople] = useState<Array<DocumentPerson>>([]);

  useEffect(() => {
    if (!session) {
      setPeople([]);
      return;
    }

    const read: () => void = (): void => {
      setPeople(getOtherPeople(session));
    };

    read();
    session.awareness.on("change", read);

    return (): void => {
      session.awareness.off("change", read);
    };
  }, [session]);

  return people;
};

export const useDocumentSyncState: (
  session: DocumentSyncSession | null,
) => DocumentSyncState | null = (
  session: DocumentSyncSession | null,
): DocumentSyncState | null => {
  const [state, setState] = useState<DocumentSyncState | null>(
    session ? session.getState() : null,
  );

  useEffect(() => {
    if (!session) {
      setState(null);
      return;
    }

    setState(session.getState());
    return session.subscribe(setState);
  }, [session]);

  return state;
};

const MAX_AVATARS: number = 5;

export const DocumentPeople: FunctionComponent<{
  people: Array<DocumentPerson>;
}> = (props: { people: Array<DocumentPerson> }): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.people.length === 0) {
    return <></>;
  }

  const shown: Array<DocumentPerson> = props.people.slice(0, MAX_AVATARS);
  const more: number = props.people.length - shown.length;

  return (
    <div
      className="flex items-center -space-x-1.5"
      role="group"
      aria-label={translator.translateText(PEOPLE_HERE)}
      data-testid="document-people"
    >
      {shown.map((person: DocumentPerson): ReactElement => {
        return (
          <Tooltip key={person.id} text={person.name} isTextTranslated={true}>
            <span
              className="inline-flex rounded-full p-0.5"
              style={{ boxShadow: `0 0 0 2px ${person.color}` }}
              data-testid="document-person"
            >
              <PeopleAvatar
                item={{
                  kind: PeoplePickerKind.User,
                  name: person.name,
                  userId: person.id,
                }}
                size="xs"
              />
              <span className="sr-only">{person.name}</span>
            </span>
          </Tooltip>
        );
      })}
      {more > 0 ? (
        <span className="pl-3 text-xs font-medium text-gray-600">
          {translator.translatePlural(
            { one: "+{{count}} more", other: "+{{count}} more" },
            more,
          )}
        </span>
      ) : (
        <></>
      )}
    </div>
  );
};

interface StatusLook {
  icon: IconProp;
  label: string;
  note?: string | undefined;
  className: string;
}

/*
 * The two words that take turns as someone writes, each time what they
 * wrote is sent and saved. The status keeps the room of the wider of them,
 * in the reader's language, so nothing beside it moves as they change
 * places (#13583): the header shifted sideways with every word typed.
 */
export const ALTERNATING_SAVE_LABELS: ReadonlyArray<string> = [
  translationKey("Saved"),
  translationKey("Saving…"),
];

export const getDocumentStatusLook: (state: DocumentSyncState) => StatusLook = (
  state: DocumentSyncState,
): StatusLook => {
  // Edits made here that the server will not take now: said, never "View only".
  if (state.hasLoaded && !state.canEdit && state.hasUnsavedChanges) {
    return {
      icon: IconProp.Alert,
      label: "Not saved",
      note: NOT_SAVED_NO_LONGER_EDITABLE_NOTE,
      className: "text-red-700",
    };
  }

  if (state.refusal === PostmortemDocumentRefusal.ReadOnly || !state.canEdit) {
    if (state.hasLoaded) {
      return {
        icon: IconProp.Lock,
        label: VIEW_ONLY,
        note: VIEW_ONLY_NOTE,
        className: "text-gray-600",
      };
    }
  }

  switch (state.status) {
    case DocumentSyncStatus.Saved:
      return {
        icon: IconProp.CheckCircle,
        label: "Saved",
        className: "text-gray-600",
      };
    case DocumentSyncStatus.Saving:
      return {
        icon: IconProp.ArrowPath,
        label: "Saving…",
        className: "text-gray-600",
      };
    case DocumentSyncStatus.Offline:
      return {
        icon: IconProp.NoSignal,
        label: "Offline",
        note: OFFLINE_NOTE,
        className: "text-amber-700",
      };
    case DocumentSyncStatus.Refused:
      return state.refusal === PostmortemDocumentRefusal.TooLarge
        ? {
            icon: IconProp.Alert,
            label: "Not saved",
            note: TOO_LARGE_NOTE,
            className: "text-red-700",
          }
        : {
            icon: IconProp.Lock,
            label: NOT_AVAILABLE,
            note: NOT_AVAILABLE_NOTE,
            className: "text-gray-600",
          };
    default:
      return {
        icon: IconProp.ArrowPath,
        label: "Connecting…",
        className: "text-gray-600",
      };
  }
};

export const DocumentSaveStatus: FunctionComponent<{
  state: DocumentSyncState;
}> = (props: { state: DocumentSyncState }): ReactElement => {
  const translator: Translator = useTranslator();
  const look: StatusLook = getDocumentStatusLook(props.state);
  const label: string | undefined = translator.translateText(look.label);

  /*
   * Saved and Saving… sit in one cell of a grid over the other's room,
   * which is kept and not drawn: never read out, never seen.
   */
  const words: ReactElement = ALTERNATING_SAVE_LABELS.includes(look.label) ? (
    <span className="inline-grid" data-testid="document-save-status-room">
      {ALTERNATING_SAVE_LABELS.map((reserved: string): ReactElement => {
        return (
          <span
            key={reserved}
            className="invisible col-start-1 row-start-1 whitespace-nowrap"
            aria-hidden="true"
          >
            {translator.translateText(reserved)}
          </span>
        );
      })}
      <span
        className="col-start-1 row-start-1 whitespace-nowrap"
        data-testid="document-save-status-label"
      >
        {label}
      </span>
    </span>
  ) : (
    <span data-testid="document-save-status-label">{label}</span>
  );

  const content: ReactElement = (
    <span
      className={`inline-flex items-center gap-1.5 text-xs font-medium ${look.className}`}
      role="status"
      aria-live="polite"
      data-testid="document-save-status"
      data-status={props.state.status}
    >
      <Icon icon={look.icon} className="h-3.5 w-3.5" />
      {words}
    </span>
  );

  if (!look.note) {
    return content;
  }

  return <Tooltip text={look.note}>{content}</Tooltip>;
};

import DocumentSyncSession, {
  DocumentSyncPerson,
} from "Common/UI/Components/CollaborativeEditor/DocumentSyncSession";
import ObjectID from "Common/Types/ObjectID";
import Realtime, {
  PostmortemDocumentChannel,
  PostmortemDocumentChannelHandlers,
} from "Common/UI/Utils/Realtime";
import { pickColorForName } from "Common/Utils/DistinctColor";
import { yDocToMarkdown } from "Common/Utils/CollaborativeDocument/DocumentYjs";
import { MutableRefObject, useEffect, useRef, useState } from "react";

/*
 * THE LIVE DOCUMENT OF AN INCIDENT'S POSTMORTEM, ON ITS PAGE (#12071).
 *
 * Opens the document over the Dashboard's realtime connection
 * (Realtime.openPostmortemDocument) for as long as the page is open, as
 * the person signed in - their name and the colour of their cursor, which
 * the server sets on every cursor they send anyway - and closes it as the
 * page goes. Made inside an effect, so a second effect run (React's strict
 * mode) opens a second document rather than reviving a closed one.
 *
 * Also hands the page the document's Markdown as it changes, a moment after
 * the typing stops: what the action items read the postmortem's list from.
 */

export interface PostmortemDocumentSessionState {
  session: DocumentSyncSession | null;
  // The document as Markdown, as of a moment ago; null until it has loaded.
  markdown: string | null;
}

// How long the Markdown waits for the typing to stop.
export const MARKDOWN_SETTLE_MS: number = 600;

export const getPersonColor: (userId: string) => string = (
  userId: string,
): string => {
  return pickColorForName(userId.trim().toLowerCase()).toString();
};

const usePostmortemDocumentSession: (data: {
  projectId: ObjectID | null;
  incidentId: ObjectID;
  person: DocumentSyncPerson | null;
}) => PostmortemDocumentSessionState = (data: {
  projectId: ObjectID | null;
  incidentId: ObjectID;
  person: DocumentSyncPerson | null;
}): PostmortemDocumentSessionState => {
  const [session, setSession] = useState<DocumentSyncSession | null>(null);
  const [markdown, setMarkdown] = useState<string | null>(null);
  const timer: MutableRefObject<ReturnType<typeof setTimeout> | null> =
    useRef<ReturnType<typeof setTimeout> | null>(null);

  const projectId: string | null = data.projectId?.toString() || null;
  const incidentId: string = data.incidentId.toString();
  const personId: string | null = data.person?.id || null;

  useEffect(() => {
    if (!projectId || !data.person) {
      return;
    }

    const opened: DocumentSyncSession = new DocumentSyncSession({
      person: data.person,
      transport: {
        open: (
          handlers: PostmortemDocumentChannelHandlers,
        ): PostmortemDocumentChannel => {
          return Realtime.openPostmortemDocument({
            tenantId: new ObjectID(projectId),
            incidentId: new ObjectID(incidentId),
            handlers: handlers,
          });
        },
      },
    });

    const readMarkdown: () => void = (): void => {
      if (timer.current) {
        clearTimeout(timer.current);
      }

      timer.current = setTimeout((): void => {
        timer.current = null;

        if (opened.getState().hasLoaded) {
          setMarkdown(yDocToMarkdown(opened.document));
        }
      }, MARKDOWN_SETTLE_MS);
    };

    opened.document.on("update", readMarkdown);
    const stopListening: () => void = opened.subscribe((): void => {
      readMarkdown();
    });

    opened.start();
    setSession(opened);

    return (): void => {
      if (timer.current) {
        clearTimeout(timer.current);
        timer.current = null;
      }

      stopListening();
      opened.document.off("update", readMarkdown);
      opened.destroy();
      setSession(null);
      setMarkdown(null);
    };
  }, [projectId, incidentId, personId]);

  return { session: session, markdown: markdown };
};

export default usePostmortemDocumentSession;

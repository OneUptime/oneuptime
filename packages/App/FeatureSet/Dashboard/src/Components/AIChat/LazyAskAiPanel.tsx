/*
 * Type-only on purpose: the one place the panel is loaded is App.tsx's
 * import(), with its words (#12651), so it stays out of the first load of
 * every page.
 */
import type AskAiPanel from "./AskAiPanel";
import {
  AskAiEventRead,
  AskAiRequest,
  openAskAi,
  readAskAiEvent,
  takePendingAskAiRequest,
} from "./AskAiEvents";
import { hasOpenDialogOtherThan, isAskAiShortcut } from "./AskAiShortcut";
import { ShellSurface, useShellSurface } from "../Shell/ShellSurface";
import EventName from "../../Utils/EventName";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import { LazyLibrary } from "Common/UI/Utils/LazyLibrary";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
} from "react";

/*
 * Ask AI as every page mounts it (App.tsx). It draws nothing until it is
 * opened, yet every page's first load carried the whole of it: the panel,
 * its conversations, answers, history and export (#12412). So it is a file
 * of its own, fetched once the page has settled (ShellSurface). A way in
 * used before then - the AI_CHAT_TOGGLE event every way in sends
 * (AskAiEvents), or Cmd/Ctrl + I - fetches it at once and opens it the
 * moment it is there, as it was asked to: on a prompt, on a conversation,
 * or as it is.
 */
export interface ComponentProps {
  /*
   * The panel, with its words in the reader's language: App.tsx loads it
   * as an area of its own (withLocaleArea), so its words are not in every
   * language's core, loaded before every page's first render (#12651). It
   * is there once both are in, so its first frame is in that language.
   */
  panel: LazyLibrary<typeof AskAiPanel>;
}

// How the panel was asked to open before it was there, and on which page.
export interface WaitingRequest {
  // As it is ({}), or as a request asks.
  request: AskAiRequest;
  pathname: string;
}

/*
 * The request as the panel is to read it, now that it is there. The chat's
 * own address asks for the panel and passes the browser on to the page
 * beside it (AICopilot, isForwarded): the panel lets that one navigation
 * by, so it is not taken for the person leaving. When the browser has moved
 * on before the panel is there, the forward is done: the panel opens on the
 * page it was passed to, and its next navigation is the person's own, which
 * steps a sheet aside as it always does.
 */
export function getRequestToReplay(waiting: WaitingRequest): AskAiRequest {
  if (
    !waiting.request.isForwarded ||
    window.location.pathname === waiting.pathname
  ) {
    return waiting.request;
  }

  const request: AskAiRequest = { ...waiting.request };
  delete request.isForwarded;
  return request;
}

const LazyAskAiPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const panel: ShellSurface<typeof AskAiPanel> = useShellSurface(props.panel);
  /*
   * How the panel was asked to open before it was there. Taken from
   * AskAiEvents too, so the panel reads it from here once, not twice.
   */
  const openRequest: React.MutableRefObject<WaitingRequest | null> =
    useRef<WaitingRequest | null>(null);
  const isThere: boolean = panel.surface !== null;
  const ask: () => void = panel.ask;

  // Until the panel is there, its ways in wait for it here.
  useEffect(() => {
    if (isThere) {
      return;
    }

    const waitFor: (request: AskAiRequest) => void = (
      request: AskAiRequest,
    ): void => {
      openRequest.current = {
        request: request,
        pathname: window.location.pathname,
      };
      ask();
    };

    // A request made before this was listening: the chat's address, opened on its own.
    const pending: AskAiRequest | null = takePendingAskAiRequest();

    if (pending) {
      waitFor(pending);
    }

    const onToggle: (event: CustomEvent) => void = (
      event: CustomEvent,
    ): void => {
      const read: AskAiEventRead = readAskAiEvent(event);

      // Handled here: it is no longer waiting for the panel.
      takePendingAskAiRequest();
      waitFor(read.isToggle ? {} : read.request);
    };

    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      // A dialog over the page keeps the focus it is holding, and these keys.
      if (!isAskAiShortcut(event) || hasOpenDialogOtherThan(null)) {
        return;
      }

      event.preventDefault();
      waitFor({});
    };

    GlobalEvents.addEventListener(EventName.AI_CHAT_TOGGLE, onToggle);
    window.addEventListener("keydown", onKeyDown);

    return () => {
      GlobalEvents.removeEventListener(EventName.AI_CHAT_TOGGLE, onToggle);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [isThere, ask]);

  /*
   * Once it is there - its own listeners in place, as a child's effects run
   * before this one's - it opens as it was asked to.
   */
  useEffect(() => {
    const waiting: WaitingRequest | null = openRequest.current;

    if (!isThere || !waiting) {
      return;
    }

    openRequest.current = null;
    openAskAi(getRequestToReplay(waiting));
  }, [isThere]);

  // A fetch that failed opens nothing: the next way in used asks again.
  useEffect(() => {
    if (panel.error) {
      openRequest.current = null;
    }
  }, [panel.error]);

  if (!panel.surface) {
    return <></>;
  }

  const Panel: typeof AskAiPanel = panel.surface;

  return <Panel />;
};

export default LazyAskAiPanel;

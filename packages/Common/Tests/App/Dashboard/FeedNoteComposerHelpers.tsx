import "@testing-library/jest-dom";
import { expect } from "@jest/globals";
import {
  act,
  fireEvent,
  render,
  RenderResult,
  screen,
  within,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { EventNoteKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteKind";
import useFeedNoteComposer, {
  FeedNoteComposerControls,
  FeedNoteComposerOptions,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/useFeedNoteComposer";
import { EventPanelAction } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { MockFunction } from "../../MockType";

/*
 * Shared steps for the tests that write a note at the top of an event's feed
 * (useFeedNoteComposer). Each test file keeps its own jest.mock calls (they
 * are hoisted per file); this stands in for the event's page around the
 * feed, and drives what it draws.
 */

export const NOTIFY_FLAG: string =
  "shouldStatusPageSubscribersBeNotifiedOnNoteCreated";

// The composer's sentences under "Notify status page subscribers".
export const NOTIFYING_DESCRIPTION: string =
  "Subscribers will be notified about this update as soon as you post it.";
export const UNTICKED_ON_NOTIFYING_EVENT_DESCRIPTION: string =
  "The update will appear on your status page without notifying subscribers.";

export interface FeedNoteKinds {
  // "Post Update" where the event has public notes, "Add Note" where not.
  actionLabel: string;
  publicNoteKind?: EventNoteKind<BaseModel> | undefined;
  privateNoteKind: EventNoteKind<BaseModel>;
}

export interface FeedParts {
  noteComposer: ReactElement | null;
  refreshToken: number;
}

export interface EventPageProps extends FeedNoteKinds {
  showFeed?: FeedNoteComposerOptions["showFeed"];
  renderFeed: (parts: FeedParts) => ReactElement;
}

export const HEADER_ACTION_ID: string = "event-post-update-btn";

/*
 * What an event's page puts around its feed: the header's button that opens
 * the composer, and the feed that has the composer at its top and is read
 * again once a note is posted.
 */
export const EventPage: FunctionComponent<EventPageProps> = (
  props: EventPageProps,
): ReactElement => {
  const [refreshToken, setRefreshToken] = useState<number>(0);
  const controls: FeedNoteComposerControls = useFeedNoteComposer({
    actionId: HEADER_ACTION_ID,
    actionLabel: props.actionLabel,
    publicNoteKind: props.publicNoteKind,
    privateNoteKind: props.privateNoteKind,
    showFeed: props.showFeed,
    onPosted: () => {
      setRefreshToken((token: number): number => {
        return token + 1;
      });
    },
  });

  return (
    <>
      <header>
        {controls.actions.map((action: EventPanelAction): ReactElement => {
          return (
            <button
              key={action.id}
              type="button"
              data-testid={action.id}
              data-tooltip={action.tooltip}
              data-shortcut={action.shortcutKey}
              disabled={action.isDisabled}
              onClick={action.onClick}
            >
              {action.label}
            </button>
          );
        })}
      </header>
      {props.renderFeed({ noteComposer: controls.composer, refreshToken })}
    </>
  );
};

export async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

export async function renderAndSettle(
  element: ReactElement,
): Promise<RenderResult> {
  const view: RenderResult = render(element);
  await flush();
  return view;
}

// The one line the composer is folded to: pressed anywhere, it opens.
export function noteLine(): HTMLElement {
  return within(screen.getByTestId("note-composer-prompt")).getAllByRole(
    "button",
  )[0]!;
}

export function openComposer(): HTMLElement {
  return screen.getByTestId("note-composer");
}

// The line writes the note only the team reads, where the reader may.
export async function openPrivateNote(): Promise<HTMLElement> {
  fireEvent.click(noteLine());
  await flush();

  return openComposer();
}

// "Add Public Note", at the end of the line.
export async function openPublicNote(): Promise<HTMLElement> {
  fireEvent.click(screen.getByTestId("feed-add-public-note"));
  await flush();

  return openComposer();
}

export function noteEditor(composer: HTMLElement): HTMLTextAreaElement {
  return within(composer).getByLabelText("Note text") as HTMLTextAreaElement;
}

export function writeNote(composer: HTMLElement, text: string): void {
  fireEvent.change(noteEditor(composer), { target: { value: text } });
}

export function notifyCheckbox(composer: HTMLElement): HTMLInputElement {
  return within(composer).getByRole("checkbox", {
    name: "Notify status page subscribers",
  }) as HTMLInputElement;
}

export function notifyDescription(composer: HTMLElement): string {
  return (
    within(composer).getByTestId("note-notify-description").textContent || ""
  );
}

export async function postNote(composer: HTMLElement): Promise<void> {
  await act(async () => {
    fireEvent.click(within(composer).getByTestId("note-submit"));
  });
  await flush();
}

// Close keeps the draft: the line shows it.
export async function closeComposer(composer: HTMLElement): Promise<void> {
  fireEvent.click(within(composer).getByTestId("note-composer-close"));
  await flush();
}

// What ModelAPI.create would put on the wire for the index-th note posted.
export function postedPayload(
  createMock: MockFunction,
  index: number = 0,
): Record<string, unknown> {
  const call: Array<unknown> | undefined = createMock.mock.calls[index];

  expect(call).toBeDefined();

  const request: { model: BaseModel; modelType: { new (): BaseModel } } =
    call![0] as { model: BaseModel; modelType: { new (): BaseModel } };

  return JSON.parse(
    JSON.stringify(BaseModel.toJSON(request.model, request.modelType)),
  ) as Record<string, unknown>;
}

export function postedModelType(
  createMock: MockFunction,
  index: number = 0,
): { new (): BaseModel } {
  return (
    createMock.mock.calls[index]![0] as { modelType: { new (): BaseModel } }
  ).modelType;
}

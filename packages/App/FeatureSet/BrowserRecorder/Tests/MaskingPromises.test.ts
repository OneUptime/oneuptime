import {
  SessionReplayChunkEnvelope,
  SessionReplayConfigResponse,
} from "Common/Types/Rum/SessionReplay";
import SessionReplayCaptureTrigger from "Common/Types/Rum/SessionReplayCaptureTrigger";
import SessionReplayConsentMode from "Common/Types/Rum/SessionReplayConsentMode";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import { record } from "rrweb";
import { RecorderInitOptions } from "../src/Config";
import Recorder from "../src/Recorder";

/*
 * What each masking mode and each masking class promises, held to on every
 * way the page reaches a recording: the first snapshot, a change made later,
 * a part of the page added later and the next snapshot - in the page itself,
 * in an open shadow root and in a same-origin frame.
 *
 * NoUnmaskedText.test.ts asks whether one rich page leaks anything. This
 * asks the same of each promise on its own, and that nothing a promise does
 * not cover is hidden with it: a replay that hides too much is as useless as
 * one that hides too little is harmful. The real recorder and the real
 * rrweb, read from the bytes they post.
 */

const INIT_OPTIONS: RecorderInitOptions = {
  host: "https://oneuptime.com",
  token: "test-token",
  appIdentifier: "app-1",
};

const EVENT_TYPE_FULL_SNAPSHOT: number = 2;
const EVENT_TYPE_INCREMENTAL: number = 3;
const SOURCE_MUTATION: number = 0;
const SOURCE_INPUT: number = 5;

const INPUT_MASK: string = "•••";

const DEFAULT_MODE: SessionReplayMaskingMode =
  SessionReplayMaskingMode.MaskSensitiveInputsOnly;
const INPUTS_ONLY: SessionReplayMaskingMode =
  SessionReplayMaskingMode.MaskInputsOnly;
const ALL_TEXT: SessionReplayMaskingMode = SessionReplayMaskingMode.MaskAllText;

const EVERY_MODE: Array<SessionReplayMaskingMode> = [
  DEFAULT_MODE,
  INPUTS_ONLY,
  ALL_TEXT,
];

interface RecordedEvent {
  type: number;
  data: Record<string, unknown>;
}

interface SerializedElement {
  id: number;
  tagName?: string;
  attributes?: Record<string, unknown>;
  textContent?: string;
  childNodes?: Array<SerializedElement>;
}

/* One part of a page, and where in the page it sits. */
interface Place {
  name: string;

  /* rrweb does not say there that ticking one circle clears the others. */
  isGroupUntold?: boolean;

  /*
   * Puts the markup there, inside an element of the page with the given
   * class, and hands back what to look it up in.
   */
  put: (html: string, className?: string) => ParentNode;
}

function addSection(className: string): HTMLElement {
  const section: HTMLElement = document.createElement("section");

  section.className = className;
  document.body.appendChild(section);

  return section;
}

const PLACES: Array<Place> = [
  {
    name: "the page",
    put: (html: string, className: string = ""): ParentNode => {
      const section: HTMLElement = addSection(className);

      section.innerHTML = html;

      return section;
    },
  },
  {
    name: "an open shadow root",
    isGroupUntold: true,
    put: (html: string, className: string = ""): ParentNode => {
      const host: HTMLElement = document.createElement("div");
      const root: ShadowRoot = host.attachShadow({ mode: "open" });

      root.innerHTML = html;
      addSection(className).appendChild(host);

      return root;
    },
  },
  {
    name: "a same-origin frame",
    put: (html: string, className: string = ""): ParentNode => {
      const frame: HTMLIFrameElement = document.createElement("iframe");

      addSection(className).appendChild(frame);

      const body: HTMLElement = frame.contentDocument!.body;

      body.innerHTML = html;

      return body;
    },
  },
];

describe("what a masking mode promises holds everywhere on the page", (): void => {
  let fetchMock: jest.Mock;
  let recorder: Recorder | null = null;

  const globalRecord: Record<string, unknown> = globalThis as unknown as Record<
    string,
    unknown
  >;

  beforeEach((): void => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    document.body.innerHTML = "<h1>Your account</h1>";

    /* Identity encoding, so what is posted can be read back here. */
    delete globalRecord["CompressionStream"];

    fetchMock = jest.fn().mockResolvedValue({
      status: 202,
      headers: {
        get: (): string | null => {
          return null;
        },
      },
      text: async (): Promise<string> => {
        return "";
      },
    });

    globalRecord["fetch"] = fetchMock;
    (window as unknown as Record<string, unknown>)["fetch"] = fetchMock;
  });

  afterEach((): void => {
    if (recorder) {
      recorder.stop();
      recorder = null;
    }

    jest.restoreAllMocks();
  });

  /* Long enough for rrweb to read a new frame and a value set by script. */
  const settle: () => Promise<void> = async (): Promise<void> => {
    for (let turn: number = 0; turn < 4; turn++) {
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 1);
      });
    }
  };

  const startRecording: (
    maskingMode: SessionReplayMaskingMode,
    overrides?: Partial<SessionReplayConfigResponse>,
  ) => Promise<void> = async (
    maskingMode: SessionReplayMaskingMode,
    overrides: Partial<SessionReplayConfigResponse> = {},
  ): Promise<void> => {
    recorder = new Recorder({
      initOptions: INIT_OPTIONS,
      config: {
        enabled: true,
        recorderVersion: "11.7.3",
        maskingMode: maskingMode,
        captureTrigger: SessionReplayCaptureTrigger.Always,
        consentMode: SessionReplayConsentMode.NotRequired,
        samplePercentage: 100,
        maskSelectors: [],
        blockSelectors: [],
        urlAllowlist: [],
        ignoreErrorPatterns: [],
        recordCanvas: false,
        captureUserIdentity: false,
        respectDoNotTrack: true,
        configEpoch: 1,
        directive: "continue",
        ...overrides,
      },
    });
    recorder.start();
    await settle();
  };

  const takeSnapshot: () => Promise<void> = async (): Promise<void> => {
    await settle();
    record.takeFullSnapshot();
    await settle();
  };

  interface Recording {
    /* Everything that was posted, as text. */
    text: string;
    events: Array<RecordedEvent>;
    envelopes: Array<SessionReplayChunkEnvelope>;
  }

  /* The visitor leaves, and the recorder posts all it still holds. */
  const endRecording: () => Promise<Recording> =
    async (): Promise<Recording> => {
      await settle();

      const hide: Event = new Event("pagehide");

      Object.defineProperty(hide, "persisted", { value: false });
      window.dispatchEvent(hide);
      await settle();

      const recording: Recording = { text: "", events: [], envelopes: [] };

      for (const call of fetchMock.mock.calls) {
        const body: Uint8Array = (call[1] as Record<string, unknown>)[
          "body"
        ] as Uint8Array;
        let offset: number = 0;

        recording.text += new TextDecoder().decode(body);

        while (offset < body.length) {
          const rest: Uint8Array = body.subarray(offset);
          const newline: number = rest.indexOf(10);
          const envelope: SessionReplayChunkEnvelope = JSON.parse(
            new TextDecoder().decode(rest.subarray(0, newline)),
          ) as SessionReplayChunkEnvelope;
          const end: number = newline + 1 + envelope.payloadBytes;

          recording.envelopes.push(envelope);
          recording.events.push(
            ...(JSON.parse(
              new TextDecoder().decode(rest.subarray(newline + 1, end)),
            ) as Array<RecordedEvent>),
          );
          offset += end;
        }
      }

      return recording;
    };

  /* Every element a snapshot or a mutation put into the recording, in order. */
  const recordedElements: (recording: Recording) => Array<SerializedElement> = (
    recording: Recording,
  ): Array<SerializedElement> => {
    const found: Array<SerializedElement> = [];

    const collect: (node: SerializedElement | undefined) => void = (
      node: SerializedElement | undefined,
    ): void => {
      if (!node) {
        return;
      }

      if (node.tagName) {
        found.push(node);
      }

      (node.childNodes || []).forEach(collect);
    };

    for (const event of recording.events) {
      if (event.type === EVENT_TYPE_FULL_SNAPSHOT) {
        collect(event.data["node"] as SerializedElement);
      }

      for (const add of (event.data["adds"] || []) as Array<{
        node: SerializedElement;
      }>) {
        collect(add.node);
      }
    }

    return found;
  };

  /* An attribute of an element, each time it was put into the recording. */
  const recordedAttribute: (
    recording: Recording,
    id: string,
    name: string,
  ) => Array<unknown> = (
    recording: Recording,
    id: string,
    name: string,
  ): Array<unknown> => {
    return recordedElements(recording)
      .filter((element: SerializedElement): boolean => {
        return element.attributes?.["id"] === id;
      })
      .map((element: SerializedElement): unknown => {
        return element.attributes?.[name];
      });
  };

  /* What a field shows when it is played back, each time it was recorded. */
  const recordedValues: (recording: Recording, id: string) => Array<unknown> = (
    recording: Recording,
    id: string,
  ): Array<unknown> => {
    return recordedElements(recording)
      .filter((element: SerializedElement): boolean => {
        return element.attributes?.["id"] === id;
      })
      .map((element: SerializedElement): unknown => {
        return (
          element.attributes?.["value"] ||
          (element.tagName === "textarea"
            ? (element.childNodes || [])
                .map((child: SerializedElement): string => {
                  return child.textContent || "";
                })
                .join("")
            : "")
        );
      });
  };

  /* What each input event says was typed or picked. */
  const recordedInputs: (
    recording: Recording,
  ) => Array<Record<string, unknown>> = (
    recording: Recording,
  ): Array<Record<string, unknown>> => {
    return recording.events
      .filter((event: RecordedEvent): boolean => {
        return (
          event.type === EVENT_TYPE_INCREMENTAL &&
          event.data["source"] === SOURCE_INPUT
        );
      })
      .map((event: RecordedEvent): Record<string, unknown> => {
        return { text: event.data["text"], isChecked: event.data["isChecked"] };
      });
  };

  /* The names of every attribute a change was recorded of. */
  const changedAttributes: (recording: Recording) => Array<string> = (
    recording: Recording,
  ): Array<string> => {
    return recording.events
      .filter((event: RecordedEvent): boolean => {
        return (
          event.type === EVENT_TYPE_INCREMENTAL &&
          event.data["source"] === SOURCE_MUTATION
        );
      })
      .flatMap((event: RecordedEvent): Array<string> => {
        return (
          event.data["attributes"] as Array<{
            attributes: Record<string, unknown>;
          }>
        ).flatMap(
          (change: { attributes: Record<string, unknown> }): Array<string> => {
            return Object.keys(change.attributes);
          },
        );
      });
  };

  type Field = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement;

  const find: <TElement extends Element = HTMLElement>(
    root: ParentNode,
    id: string,
  ) => TElement = <TElement extends Element = HTMLElement>(
    root: ParentNode,
    id: string,
  ): TElement => {
    return root.querySelector(`#${id}`) as TElement;
  };

  /* As the browser reports it: the field holds the text, then says so. */
  const type: (field: Field, text: string) => void = (
    field: Field,
    text: string,
  ): void => {
    field.value = text;
    field.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
  };

  for (const place of PLACES) {
    describe(`in ${place.name}`, (): void => {
      describe("a field the visitor emptied", (): void => {
        const FORM: string = `
          <input id="password" type="password" value="prefilled-password" />
          <input id="card" autocomplete="cc-number" value="prefilled-card" />
          <textarea id="code" autocomplete="one-time-code">prefilled-code</textarea>
        `;

        const empty: (root: ParentNode) => void = (root: ParentNode): void => {
          for (const id of ["password", "card", "code"]) {
            type(find<Field>(root, id), "");
          }
        };

        it.each(EVERY_MODE)(
          "no longer shows what the page had put in it under %s",
          async (mode: SessionReplayMaskingMode): Promise<void> => {
            const root: ParentNode = place.put(FORM);

            await startRecording(mode);
            empty(root);
            await takeSnapshot();

            /* The page writes the emptied textarea's text again. */
            find(root, "code").firstChild!.nodeValue = "prefilled-again";

            /* And a form that was empty before it was shown. */
            empty(place.put(FORM.replace(/prefilled/g, "prefilled-late")));

            const recording: Recording = await endRecording();

            for (const id of ["password", "card", "code"]) {
              expect(recordedValues(recording, id)).toEqual([
                INPUT_MASK,
                "",
                "",
              ]);
            }

            expect(recording.text).not.toContain("prefilled");
          },
        );

        it("is shown empty where its value is recorded", async (): Promise<void> => {
          const root: ParentNode = place.put(
            '<input id="name" value="Prefilled Name" /><textarea id="note">Prefilled Note</textarea>',
          );

          await startRecording(DEFAULT_MODE);
          type(find<Field>(root, "name"), "");
          type(find<Field>(root, "note"), "");
          await takeSnapshot();

          const recording: Recording = await endRecording();

          expect(recordedValues(recording, "name")).toEqual([
            "Prefilled Name",
            "",
          ]);
          expect(recordedValues(recording, "note")).toEqual([
            "Prefilled Note",
            "",
          ]);
        });

        it.each([INPUTS_ONLY, ALL_TEXT])(
          "does not show a value the browser could not read under %s",
          async (mode: SessionReplayMaskingMode): Promise<void> => {
            place.put(
              '<input id="born" type="date" value="17/11/1984" /><input id="amount" type="number" value="84 220" />',
            );

            await startRecording(mode);

            const recording: Recording = await endRecording();

            expect(recordedValues(recording, "born")).toEqual([""]);
            expect(recordedValues(recording, "amount")).toEqual([""]);
          },
        );
      });

      describe("a password shown before it was typed", (): void => {
        const FORM: string =
          '<input id="secret" type="password" /><input id="city" type="text" />';

        const showThenType: (root: ParentNode) => Promise<void> = async (
          root: ParentNode,
        ): Promise<void> => {
          const field: HTMLInputElement = find<HTMLInputElement>(
            root,
            "secret",
          );

          await settle();
          field.type = "text";
          await settle();
          type(field, "shown-then-typed");
          type(find<Field>(root, "city"), "Marlborough");
          await takeSnapshot();
        };

        for (const addedLater of [false, true]) {
          it.each(EVERY_MODE)(
            `stays masked under %s, in a form ${
              addedLater ? "added later" : "that was there"
            }`,
            async (mode: SessionReplayMaskingMode): Promise<void> => {
              let root: ParentNode | null = addedLater ? null : place.put(FORM);

              await startRecording(mode);
              root = root || place.put(FORM);
              await showThenType(root);

              const recording: Recording = await endRecording();

              expect(recording.text).not.toContain("shown-then");
              expect(recordedInputs(recording)).toContainEqual({
                text: INPUT_MASK,
                isChecked: false,
              });

              /* Nor does the recording tell which field was the password. */
              expect(changedAttributes(recording)).toEqual([]);
              expect(recording.text).not.toContain("data-rr-is-password");
              expect(recordedAttribute(recording, "secret", "type")).toEqual([
                "password",
                "password",
              ]);

              /* The field beside it is recorded as the mode says. */
              expect(recording.text.includes("Marlborough")).toBe(
                mode === DEFAULT_MODE,
              );
            },
          );
        }
      });
    });
  }
});

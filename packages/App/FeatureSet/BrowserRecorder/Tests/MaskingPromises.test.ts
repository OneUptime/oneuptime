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
const EVENT_TYPE_CUSTOM: number = 5;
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

    document.designMode = "off";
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

  const clicks: (recording: Recording, field: string) => Array<unknown> = (
    recording: Recording,
    field: string,
  ): Array<unknown> => {
    return recording.events
      .filter((event: RecordedEvent): boolean => {
        return (
          event.type === EVENT_TYPE_CUSTOM &&
          event.data["tag"] === "oneuptime.click"
        );
      })
      .map((event: RecordedEvent): unknown => {
        return (event.data["payload"] as Record<string, unknown>)[field];
      });
  };

  const clickLabels: (recording: Recording) => Array<unknown> = (
    recording: Recording,
  ): Array<unknown> => {
    return clicks(recording, "text");
  };

  const clickSelectors: (recording: Recording) => Array<unknown> = (
    recording: Recording,
  ): Array<unknown> => {
    return clicks(recording, "selector");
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

  /* Ticks a circle or a box, as the browser reports that. */
  const tick: (root: ParentNode, id: string) => void = (
    root: ParentNode,
    id: string,
  ): void => {
    const field: HTMLInputElement = find<HTMLInputElement>(root, id);

    field.checked = true;
    field.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
  };

  const add: (root: ParentNode, html: string) => void = (
    root: ParentNode,
    html: string,
  ): void => {
    const template: HTMLTemplateElement = document.createElement("template");

    template.innerHTML = html;
    root.append(document.importNode(template.content, true));
  };

  const click: (element: Element) => void = (element: Element): void => {
    element.dispatchEvent(
      new MouseEvent("click", { bubbles: true, composed: true }),
    );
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

      describe("a card's expiry date picked from a list", (): void => {
        it("is masked in the default mode", async (): Promise<void> => {
          const list: (id: string, token: string) => string = (
            id: string,
            token: string,
          ): string => {
            return `<select id="${id}" autocomplete="${token}"><option value="${id}-11">11</option><option value="${id}-12" selected>12</option></select>`;
          };
          const root: ParentNode = place.put(
            list("month", "billing cc-exp-month") +
              list("size", "off") +
              "<p>Pick one</p>",
          );

          await startRecording(DEFAULT_MODE);
          type(find<Field>(root, "month"), "month-11");
          type(find<Field>(root, "size"), "size-11");

          /* The page writes what is picked into its markup as well. */
          for (const id of ["month", "size"]) {
            find(root, id).firstElementChild!.setAttribute("selected", "");
          }

          await takeSnapshot();

          const recording: Recording = await endRecording();

          /* It is told of one of the two lists. */
          expect(changedAttributes(recording)).toEqual(["selected"]);
          expect(recordedInputs(recording)).toEqual([
            { text: INPUT_MASK, isChecked: false },
            { text: "size-11", isChecked: false },
          ]);
          expect(recordedValues(recording, "month")).toEqual([
            INPUT_MASK,
            INPUT_MASK,
          ]);
          expect(recordedValues(recording, "size")).toEqual([
            "size-12",
            "size-11",
          ]);
        });
      });

      describe("a part of the page that is asked to be masked", (): void => {
        /* Every text in it says who wrote it, and so does every value. */
        const PART: string = `
          <p id="said" title="WHO tooltip">WHO text</p>
          <a id="link" href="mailto:WHO@example.com">Write</a>
          <input id="typed" value="WHO value" placeholder="WHO placeholder" />
          <textarea id="note">WHO note</textarea>
          <select id="picked"><option>WHO choice</option><option>WHO other choice</option></select>
          <input id="send" type="submit" value="WHO button" />
        `;

        const change: (root: ParentNode, who: string) => void = (
          root: ParentNode,
          who: string,
        ): void => {
          find(root, "said").firstChild!.nodeValue = `${who} new text`;
          find(root, "said").title = `${who} new tooltip`;
          find(root, "typed").setAttribute("value", `${who} new value`);
          type(find<Field>(root, "typed"), `${who} typed`);
          type(find<Field>(root, "note"), `${who} typed note`);
          type(find<Field>(root, "picked"), `${who} other choice`);
          add(root, `<p>${who} added</p>`);
          root.append(`${who} bare text`);
        };

        const ASKED: Array<
          [string, string, Partial<SessionReplayConfigResponse>]
        > = [
          ["by its class", "oneuptime-mask", {}],
          ["by a mask selector", "customer", { maskSelectors: [".customer"] }],
        ];

        for (const [asked, className, config] of ASKED) {
          it.each(EVERY_MODE)(
            `shows no text and no value ${asked} under %s`,
            async (mode: SessionReplayMaskingMode): Promise<void> => {
              const root: ParentNode = place.put(
                PART.replace(/WHO/g, "Alice"),
                className,
              );

              await startRecording(mode, config);
              change(root, "Alice");
              await settle();
              change(
                place.put(PART.replace(/WHO/g, "Alice"), className),
                "Alice",
              );
              await takeSnapshot();

              const recording: Recording = await endRecording();

              expect(recording.text).not.toContain("Alice");
              expect(recordedValues(recording, "typed")).toEqual([
                INPUT_MASK,
                INPUT_MASK,
                INPUT_MASK,
                INPUT_MASK,
              ]);
            },
          );
        }

        it("leaves the rest of the page as it is", async (): Promise<void> => {
          const root: ParentNode = place.put(PART.replace(/WHO/g, "Public"));

          place.put(PART.replace(/WHO/g, "Alice"), "oneuptime-mask");
          await startRecording(DEFAULT_MODE);
          change(root, "Public");
          await takeSnapshot();

          const recording: Recording = await endRecording();

          for (const words of [
            "text",
            "tooltip",
            "value",
            "placeholder",
            "note",
            "choice",
            "button",
            "new text",
            "new tooltip",
            "new value",
            "typed",
            "typed note",
            "other choice",
            "added",
            "bare text",
          ]) {
            expect(recording.text).toContain(`Public ${words}`);
          }

          expect(recording.text).toContain("mailto:Public@example.com");
          expect(recording.text).not.toContain("Alice");
        });
      });

      describe("a part of the page where what is entered is ignored", (): void => {
        const FORM: string = `
          <p>Why are you leaving?</p>
          <input id="typed" value="Page value" />
          <textarea id="note"></textarea>
          <select id="picked"><option>One</option><option>Two</option></select>
          <input id="yes" type="radio" name="answer" value="Yes" />
          <input id="no" type="radio" name="answer" value="No" checked />
          <div id="editor" contenteditable="true">Page text</div>
        `;

        const fillIn: (root: ParentNode) => void = (root: ParentNode): void => {
          type(find<Field>(root, "typed"), "Entered text");
          type(find<Field>(root, "note"), "Entered note");
          type(find<Field>(root, "picked"), "Two");
          tick(root, "yes");
          find(root, "editor").firstChild!.nodeValue = "Entered in the editor";
        };

        it.each(EVERY_MODE)(
          "does not record it under %s",
          async (mode: SessionReplayMaskingMode): Promise<void> => {
            const root: ParentNode = place.put(FORM, "oneuptime-ignore");

            await startRecording(mode);
            fillIn(root);
            await takeSnapshot();

            const recording: Recording = await endRecording();

            expect(recordedInputs(recording)).toEqual([]);
            expect(recording.text).not.toContain("Entered");
            expect(recordedValues(recording, "typed")).toEqual([
              INPUT_MASK,
              INPUT_MASK,
            ]);
            expect(recordedAttribute(recording, "yes", "checked")).toEqual([
              undefined,
              undefined,
            ]);

            /* The form itself is recorded, and nothing counts as lost. */
            expect(recording.text.includes("Why are you leaving?")).toBe(
              mode !== ALL_TEXT,
            );
            expect(
              recording.envelopes.some(
                (envelope: SessionReplayChunkEnvelope): boolean => {
                  return envelope.droppedEvents > 0;
                },
              ),
            ).toBe(false);
          },
        );

        it("records it where that is not asked", async (): Promise<void> => {
          const root: ParentNode = place.put(FORM);

          await startRecording(DEFAULT_MODE);
          fillIn(root);
          await takeSnapshot();

          const recording: Recording = await endRecording();

          expect(recordedInputs(recording)).toEqual([
            { text: "Entered text", isChecked: false },
            { text: "Entered note", isChecked: false },
            { text: "Two", isChecked: false },
            { text: "Yes", isChecked: true },
            ...(place.isGroupUntold ? [] : [{ text: "No", isChecked: false }]),
          ]);
          expect(recording.text).toContain("Entered in the editor");
          expect(recordedAttribute(recording, "yes", "checked")).toEqual([
            undefined,
            true,
          ]);
        });
      });

      describe("an answer that is ticked", (): void => {
        const QUESTION: string = `
          <input id="yes" type="radio" name="answer" value="Answer yes" />
          <input id="no" type="radio" name="answer" value="Answer no" checked />
          <input id="terms" type="checkbox" value="Answer terms" />
        `;

        const answer: (
          mode: SessionReplayMaskingMode,
          className?: string,
        ) => Promise<Recording> = async (
          mode: SessionReplayMaskingMode,
          className: string = "",
        ): Promise<Recording> => {
          const root: ParentNode = place.put(QUESTION, className);

          await startRecording(mode);
          tick(root, "yes");
          tick(root, "terms");
          await takeSnapshot();
          place.put(QUESTION, className);

          return endRecording();
        };

        it.each([
          [INPUTS_ONLY, ""],
          [ALL_TEXT, ""],
          [DEFAULT_MODE, "oneuptime-mask"],
        ])(
          "is recorded as ticked and not as what it says under %s %s",
          async (
            mode: SessionReplayMaskingMode,
            className: string,
          ): Promise<void> => {
            const recording: Recording = await answer(mode, className);

            expect(recording.text).not.toContain("Answer");
            expect(recordedInputs(recording)).toEqual([
              { text: INPUT_MASK, isChecked: true },
              ...(place.isGroupUntold
                ? []
                : [{ text: INPUT_MASK, isChecked: false }]),
              { text: INPUT_MASK, isChecked: true },
            ]);
            expect(recordedValues(recording, "yes")).toEqual([
              INPUT_MASK,
              INPUT_MASK,
              INPUT_MASK,
            ]);
            expect(recordedAttribute(recording, "yes", "checked")).toEqual([
              undefined,
              true,
              undefined,
            ]);
          },
        );

        it("is recorded whole in the default mode", async (): Promise<void> => {
          const recording: Recording = await answer(DEFAULT_MODE);

          expect(recordedInputs(recording)).toEqual([
            { text: "Answer yes", isChecked: true },
            ...(place.isGroupUntold
              ? []
              : [{ text: "Answer no", isChecked: false }]),
            { text: "Answer terms", isChecked: true },
          ]);
          expect(recordedValues(recording, "terms")).toEqual([
            "Answer terms",
            "Answer terms",
            "Answer terms",
          ]);
        });
      });

      describe("what is written in an editor", (): void => {
        const LETTER: string = `
          <div class="oneuptime-unmask">
            <p>Your letter</p>
            <div id="editor" contenteditable="true" aria-label="Letter to us"><p id="line" title="Written tooltip">Written before</p></div>
          </div>
        `;

        const write: (root: ParentNode) => void = (root: ParentNode): void => {
          find(root, "line").firstChild!.nodeValue = "Written now";
          add(find(root, "editor"), "<p>Written <b>below</b></p>");
          find(root, "editor").append("Written at the end");
        };

        const writeTwice: (
          mode: SessionReplayMaskingMode,
        ) => Promise<Recording> = async (
          mode: SessionReplayMaskingMode,
        ): Promise<Recording> => {
          const root: ParentNode = place.put(LETTER);

          await startRecording(mode);
          write(root);
          await settle();

          /* Locked, as while it is saved, and then for good. */
          find(root, "editor").setAttribute("contenteditable", "false");
          await takeSnapshot();
          find(root, "editor").removeAttribute("contenteditable");
          await takeSnapshot();

          write(place.put(LETTER));

          return endRecording();
        };

        it("is hidden where no typed value is recorded", async (): Promise<void> => {
          const recording: Recording = await writeTwice(INPUTS_ONLY);

          expect(recording.text).not.toContain("Written");

          /* The words of the page around it are not the visitor's. */
          expect(recording.text).toContain("Your letter");
          expect(recordedAttribute(recording, "editor", "aria-label")).toEqual([
            "Letter to us",
            "Letter to us",
            "Letter to us",
            "Letter to us",
          ]);
        });

        it("is hidden among words that may be shown", async (): Promise<void> => {
          const recording: Recording = await writeTwice(ALL_TEXT);

          expect(recording.text).not.toContain("Written");
          expect(recording.text).toContain("Your letter");
        });

        it("is recorded in the default mode", async (): Promise<void> => {
          const recording: Recording = await writeTwice(DEFAULT_MODE);

          for (const words of [
            "before",
            "tooltip",
            "now",
            "below",
            "at the end",
          ]) {
            expect(recording.text).toMatch(
              new RegExp(`Written ${words}|"${words}"`),
            );
          }
        });
      });
    });
  }

  it.each([
    ["a frame", 2],
    ["the page", 0],
  ])(
    "hides what is written where %s is an editor as a whole",
    async (_name: string, index: number): Promise<void> => {
      const root: ParentNode = PLACES[index]!.put(
        '<p id="line">Written before</p>',
      );
      const line: HTMLElement = find(root, "line");

      line.ownerDocument.designMode = "on";
      await startRecording(INPUTS_ONLY);
      line.firstChild!.nodeValue = "Written now";

      const recording: Recording = await endRecording();

      expect(recording.text).not.toContain("Written");

      /* The page around a frame is not what the visitor wrote. */
      expect(recording.text.includes("Your account")).toBe(index === 2);
    },
  );

  describe("the fields of a view that is put in its own place again", (): void => {
    const VIEW: string =
      '<form><input id="city" /><input id="gift" type="checkbox" value="Gift wrap" /></form>';

    const showAgainThenFillIn: (
      className?: string,
    ) => Promise<Recording> = async (
      className: string = "",
    ): Promise<Recording> => {
      const root: ParentNode = PLACES[0]!.put(VIEW, className);
      const view: Element = root.firstElementChild!;

      await startRecording(DEFAULT_MODE);

      /*
       * What replaceChildren(view) leads to in a browser, which reports it as
       * one change: rrweb loses the view, and the player does not. jsdom
       * reports it as two.
       */
      (
        record.mirror as unknown as { removeNodeFromMap: (node: Node) => void }
      ).removeNodeFromMap(view);

      type(find<Field>(root, "city"), "Marlborough");
      tick(root, "gift");

      return endRecording();
    };

    it("are still recorded", async (): Promise<void> => {
      expect(recordedInputs(await showAgainThenFillIn())).toEqual([
        { text: "Marlborough", isChecked: false },
        { text: "Gift wrap", isChecked: true },
      ]);
    });

    it("are masked where that is asked", async (): Promise<void> => {
      expect(
        recordedInputs(await showAgainThenFillIn("oneuptime-mask")),
      ).toEqual([
        { text: INPUT_MASK, isChecked: false },
        { text: INPUT_MASK, isChecked: true },
      ]);
    });

    it("are ignored where that is asked", async (): Promise<void> => {
      expect(
        recordedInputs(await showAgainThenFillIn("oneuptime-ignore")),
      ).toEqual([]);
    });
  });

  it("hides the copy of an option that a list shows as picked, where its value is hidden", async (): Promise<void> => {
    const root: ParentNode = PLACES[0]!.put(`
      <select id="month" autocomplete="cc-exp-month"><option>11</option></select>
      <select id="size"><option>L</option></select>
    `);

    await startRecording(DEFAULT_MODE);

    /* By hand: the parser of the tests' browser leaves a list's button out. */
    for (const [id, words] of [
      ["month", "November"],
      ["size", "Large"],
    ]) {
      const button: HTMLElement = document.createElement("button");
      const picked: HTMLElement = document.createElement("selectedcontent");

      picked.textContent = words!;
      button.append(picked);
      find(root, id!).prepend(button);
    }

    const recording: Recording = await endRecording();

    expect(recording.text).not.toContain("November");
    expect(recording.text).toContain("Large");
  });

  describe("what an error says", (): void => {
    const errors: (recording: Recording) => Array<Record<string, unknown>> = (
      recording: Recording,
    ): Array<Record<string, unknown>> => {
      return recording.events
        .filter((event: RecordedEvent): boolean => {
          return event.data["tag"] === "oneuptime.error";
        })
        .map((event: RecordedEvent): Record<string, unknown> => {
          return event.data["payload"] as Record<string, unknown>;
        });
    };

    const reject: (reason: unknown) => void = (reason: unknown): void => {
      const event: Event = new Event("unhandledrejection");

      Object.defineProperty(event, "reason", { value: reason });
      window.dispatchEvent(event);
    };

    /* The browser the tests run in is V8: its stack opens with the message. */
    const fail: (mode: SessionReplayMaskingMode) => Promise<Recording> = async (
      mode: SessionReplayMaskingMode,
    ): Promise<Recording> => {
      await startRecording(mode);
      window.dispatchEvent(
        new ErrorEvent("error", {
          message: "Uncaught RangeError: Order for Alice",
          error: new RangeError("Order for Alice"),
        }),
      );
      /* One that says nothing but in its stack. */
      window.dispatchEvent(
        new ErrorEvent("error", { error: new Error("Refund for Alice") }),
      );
      reject(new TypeError("Order for Alice\nand for Alice's brother"));

      return endRecording();
    };

    it("is hidden under MaskAllText, and where it happened is not", async (): Promise<void> => {
      const recording: Recording = await fail(ALL_TEXT);

      expect(recording.text).not.toContain("Alice");
      expect(errors(recording)).toHaveLength(3);

      for (const error of errors(recording)) {
        expect(error["stack"]).toMatch(/^\w*Error\n {4}at /);
        expect(error["stack"]).toContain("MaskingPromises.test.ts");
      }
    });

    it("is recorded in the other modes", async (): Promise<void> => {
      for (const error of errors(await fail(DEFAULT_MODE))) {
        expect(error["stack"]).toContain("for Alice");
      }
    });
  });

  describe("a click in a part of the page with an editor", (): void => {
    const CARD: string = `
      <div id="card">Letter <div id="editor" contenteditable="true"><b id="word">Written</b> text</div></div>
      <div id="named" contenteditable="true" aria-label="Reply">Written reply</div>
    `;

    const clickAround: (
      mode: SessionReplayMaskingMode,
      className?: string,
    ) => Promise<Array<unknown>> = async (
      mode: SessionReplayMaskingMode,
      className: string = "",
    ): Promise<Array<unknown>> => {
      const root: ParentNode = PLACES[0]!.put(CARD, className);

      await startRecording(mode);

      for (const id of ["card", "editor", "word", "named"]) {
        click(find(root, id));
      }

      /* Once it is locked, it is no editor to look at. */
      find(root, "editor").removeAttribute("contenteditable");
      click(find(root, "card"));

      return clickLabels(await endRecording());
    };

    it("is not labelled with what was written where that is hidden", async (): Promise<void> => {
      const masked: string = "••••••••••••••••";

      expect(await clickAround(INPUTS_ONLY)).toEqual([
        "Letter",
        masked,
        "••••",
        "Reply",
        "Letter",
      ]);
    });

    it("is labelled with it in the default mode", async (): Promise<void> => {
      expect(await clickAround(DEFAULT_MODE)).toEqual([
        "Letter Written text",
        "Written text",
        "Written",
        "Reply",
        "Letter Written text",
      ]);
    });

    it("is not labelled with it where what is entered is ignored", async (): Promise<void> => {
      const labels: Array<unknown> = await clickAround(
        DEFAULT_MODE,
        "oneuptime-ignore",
      );

      expect(labels[1]).toBe("••••••••••••••••");
      expect(labels[2]).toBe("••••");
    });
  });

  describe("what is picked from a list that shows its options", (): void => {
    const LISTS: string = `
      <select id="month" autocomplete="cc-exp-month" aria-label="Expiry month" size="2">
        <option class="november" aria-label="November">11</option>
      </select>
      <select id="size" size="2"><option class="large">L</option></select>
    `;

    const pickFromBoth: (
      mode: SessionReplayMaskingMode,
    ) => Promise<Recording> = async (
      mode: SessionReplayMaskingMode,
    ): Promise<Recording> => {
      const root: ParentNode = PLACES[0]!.put(LISTS);

      await startRecording(mode);
      click(find(root, "month").firstElementChild!);
      click(find(root, "size").firstElementChild!);

      return endRecording();
    };

    it("is not told by the click where it is masked", async (): Promise<void> => {
      const recording: Recording = await pickFromBoth(DEFAULT_MODE);

      expect(clickSelectors(recording)).toEqual([
        "select#month",
        "select#size > option.large",
      ]);
      /* Masked as well: what it labels is a field of a payment card. */
      expect(clickLabels(recording)).toEqual(["••••••••••••••••", undefined]);
    });

    it("is not told where no field's value is recorded", async (): Promise<void> => {
      expect(clickSelectors(await pickFromBoth(INPUTS_ONLY))).toEqual([
        "select#month",
        "select#size",
      ]);
    });
  });
});

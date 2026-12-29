import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { JSONObject } from "../../../../Types/JSON";
import Permission from "../../../../Types/Permission";

/*
 * "Notify status page subscribers" on a new incident episode public note,
 * through the real IncidentEpisodePublicNote model, down to the payload that
 * would be POSTed.
 *
 * An episode created without notifying subscribers starts this box unticked,
 * and the note must then carry an explicit false: an unsent flag makes the
 * server decide from the episode rather than from what the user saw.
 *
 * The dashboard writes these notes in two places, both in the same composer:
 * on the episode's Public Notes page, and at the top of the Episode Feed.
 * Both are rendered here for real, editor and all. The first describes pin
 * why neither asks for the flag through a ModelForm checkbox: a form drops a
 * false default and the key never reaches the server.
 */

let capturedPayload: JSONObject | null = null;

// What the episode Public Notes page reads for its notify default.
let pageEpisode: IncidentEpisode | null = null;

jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner, Permission.User, Permission.Public];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return {
          globalPermissions: [
            Permission.ProjectOwner,
            Permission.User,
            Permission.Public,
          ],
        };
      },
    },
  };
});

jest.mock("../../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      // Whose note is kept while it is written.
      getUserId: (): unknown => {
        const ObjectIDClass: any = jest.requireActual(
          "../../../../Types/ObjectID",
        ) as any;
        return new ObjectIDClass.default(
          "77777777-7777-4777-8777-777777777777",
        );
      },
      getName: (): string => {
        return "Maya Chen";
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
      },
    },
  };
});

// The feed's composer saves the note in the project the dashboard is on.
jest.mock("../../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        const ObjectIDClass: any = jest.requireActual(
          "../../../../Types/ObjectID",
        ) as any;
        return new ObjectIDClass.default(
          "66666666-6666-4666-8666-666666666666",
        );
      },
      getCurrentProject: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

/*
 * Serializes the model the way ModelAPI.createOrUpdate does before it goes on
 * the wire, and then through JSON, so an unset value is exactly as absent as
 * it would be in the request body.
 */
jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (): Promise<IncidentEpisode | null> => {
        return pageEpisode;
      },
      getList: async (): Promise<{
        data: Array<unknown>;
        count: number;
        skip: number;
        limit: number;
      }> => {
        return { data: [], count: 0, skip: 0, limit: 0 };
      },
      getCommonHeaders: (): JSONObject => {
        return {};
      },
      createOrUpdate: async (data: {
        model: IncidentEpisodePublicNote;
        modelType: typeof IncidentEpisodePublicNote;
      }): Promise<{ data: JSONObject }> => {
        capturedPayload = JSON.parse(
          JSON.stringify(BaseModel.toJSON(data.model, data.modelType)),
        ) as JSONObject;
        return { data: {} };
      },
      // The Public Notes page's composer posts through create.
      create: async (data: {
        model: IncidentEpisodePublicNote;
        modelType: typeof IncidentEpisodePublicNote;
      }): Promise<{ data: JSONObject }> => {
        capturedPayload = JSON.parse(
          JSON.stringify(BaseModel.toJSON(data.model, data.modelType)),
        ) as JSONObject;
        return { data: {} };
      },
    },
  };
});

jest.mock("../../../../UI/Components/Feed/Feed", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <div data-testid="rendered-feed" />;
    },
  };
});

import ModelForm, { FormType } from "../../../../UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import Field from "../../../../UI/Components/Forms/Types/Field";
import Fields from "../../../../UI/Components/Forms/Types/Fields";
import FormValues from "../../../../UI/Components/Forms/Types/FormValues";
import IncidentEpisode from "../../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodePublicNote from "../../../../Models/DatabaseModels/IncidentEpisodePublicNote";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "../../../../Models/DatabaseModels/Project";
import Route from "../../../../Types/API/Route";
import ObjectID from "../../../../Types/ObjectID";
import PublicNoteSubscriberNotificationDefault from "../../../../Types/StatusPage/PublicNoteSubscriberNotificationDefault";
import Navigation from "../../../../UI/Utils/Navigation";
import { resetEventNoteDraftsForTests } from "../../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteDraftStorage";
import {
  getIncidentEpisodePrivateNoteKind,
  getIncidentEpisodePublicNoteKind,
} from "../../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteKinds/IncidentEpisodeNoteKinds";
import IncidentEpisodeFeedElement from "../../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/IncidentEpisodeFeed";
import EpisodePublicNote from "../../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/EpisodeView/PublicNote";
import { refuseRequestsTo } from "../../../Helpers/RealNetworkRequests";
import {
  EventPage,
  FeedParts,
} from "../../../App/Dashboard/FeedNoteComposerHelpers";
import { answerPublicNoteReach } from "../../../App/Dashboard/PublicNoteReachAnswers";

/*
 * Reads the page makes that these tests leave unanswered: refused at
 * once, as the network refused them, and taken as reads it could not
 * make (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo(["/incident-episode-public-note/approval/policy"]);

const EPISODE_ID: string = "55555555-5555-4555-8555-555555555555";
const PROJECT_ID: string = "66666666-6666-4666-8666-666666666666";
const NOTIFY_FIELD: string =
  "shouldStatusPageSubscribersBeNotifiedOnNoteCreated";
const NOTE_PLACEHOLDER: string = "Write a public note";
const NOTE_TEXT: string =
  "We have identified the cause and are rolling out a fix.";
const CHECKBOX_TITLE: string = "Notify Status Page Subscribers";
const NOTIFYING_DESCRIPTION: string =
  "Should status page subscribers be notified?";

/*
 * A plain text note field, so the tests can type into it. The dashboard's own
 * forms use a markdown editor, which is not what is under test here.
 */
const noteField: Field<IncidentEpisodePublicNote> = {
  field: { note: true },
  title: "Public Episode Note",
  fieldType: FormFieldSchemaType.LongText,
  required: true,
  placeholder: NOTE_PLACEHOLDER,
};

interface RenderOptions {
  notifyByDefault: boolean;
  seedInitialValue: boolean;
}

async function renderForm(
  fields: Fields<IncidentEpisodePublicNote>,
  initialValues: FormValues<IncidentEpisodePublicNote> | undefined,
): Promise<void> {
  await act(async (): Promise<void> => {
    render(
      <ModelForm<IncidentEpisodePublicNote>
        modelType={IncidentEpisodePublicNote}
        id="incident-episode-public-note-form"
        name="Episode > Public Note"
        fields={fields}
        formType={FormType.Create}
        initialValues={initialValues}
        onSuccess={(): void => {
          // Not asserted on.
        }}
        submitButtonText="Save"
      />,
    );
  });
}

/*
 * The shape the dashboard's episode public note forms use: a note, and the
 * notify checkbox whose default and description follow the episode.
 */
async function renderNoteForm(options: RenderOptions): Promise<void> {
  const fields: Fields<IncidentEpisodePublicNote> = [
    noteField,
    {
      field: { shouldStatusPageSubscribersBeNotifiedOnNoteCreated: true },
      title: CHECKBOX_TITLE,
      description: options.notifyByDefault
        ? NOTIFYING_DESCRIPTION
        : PublicNoteSubscriberNotificationDefault.quietIncidentEpisodeDescription,
      fieldType: FormFieldSchemaType.Checkbox,
      defaultValue: options.notifyByDefault,
      required: false,
    },
  ];

  const initialValues: FormValues<IncidentEpisodePublicNote> | undefined =
    options.seedInitialValue
      ? {
          shouldStatusPageSubscribersBeNotifiedOnNoteCreated:
            options.notifyByDefault,
        }
      : undefined;

  await renderForm(fields, initialValues);
}

function notifyCheckbox(): HTMLInputElement {
  return screen.getByRole("checkbox", {
    name: CHECKBOX_TITLE,
  }) as HTMLInputElement;
}

async function writeNote(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.change(screen.getByPlaceholderText(NOTE_PLACEHOLDER), {
      target: { value: NOTE_TEXT },
    });
  });
}

async function toggleNotify(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(notifyCheckbox());
  });
}

async function submit(): Promise<JSONObject> {
  await act(async (): Promise<void> => {
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
  });

  if (!capturedPayload) {
    throw new Error("The form did not submit");
  }

  return capturedPayload;
}

beforeEach(() => {
  // Whether a status page shows the event: one does, and notifies (#9735).
  answerPublicNoteReach();
  window.localStorage.clear();
  resetEventNoteDraftsForTests();
  pageEpisode = null;
});

afterEach(() => {
  cleanup();
  capturedPayload = null;
  jest.restoreAllMocks();
});

describe("public note form on an episode created without notifying subscribers", () => {
  test("starts with the box unticked and explains why", async () => {
    await renderNoteForm({ notifyByDefault: false, seedInitialValue: true });

    expect(notifyCheckbox()).not.toBeChecked();
    expect(
      screen.getByText(
        PublicNoteSubscriberNotificationDefault.quietIncidentEpisodeDescription,
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(NOTIFYING_DESCRIPTION)).toBeNull();
  });

  test("sends an explicit false when the box is left unticked", async () => {
    await renderNoteForm({ notifyByDefault: false, seedInitialValue: true });

    await writeNote();
    const payload: JSONObject = await submit();

    expect(Object.keys(payload)).toContain(NOTIFY_FIELD);
    expect(payload[NOTIFY_FIELD]).toBe(false);
    expect(payload["note"]).toBe(NOTE_TEXT);
  });

  test("sends true when the user ticks the box", async () => {
    await renderNoteForm({ notifyByDefault: false, seedInitialValue: true });

    await writeNote();
    await toggleNotify();

    expect(notifyCheckbox()).toBeChecked();

    const payload: JSONObject = await submit();

    expect(payload[NOTIFY_FIELD]).toBe(true);
  });

  test("sends false again when the user ticks and then unticks the box", async () => {
    await renderNoteForm({ notifyByDefault: false, seedInitialValue: true });

    await writeNote();
    await toggleNotify();
    await toggleNotify();

    expect(notifyCheckbox()).not.toBeChecked();

    const payload: JSONObject = await submit();

    expect(payload[NOTIFY_FIELD]).toBe(false);
  });
});

describe("public note form on an episode that notified subscribers", () => {
  test("starts with the box ticked and the usual description", async () => {
    await renderNoteForm({ notifyByDefault: true, seedInitialValue: true });

    expect(notifyCheckbox()).toBeChecked();
    expect(screen.getByText(NOTIFYING_DESCRIPTION)).toBeInTheDocument();
    expect(
      screen.queryByText(
        PublicNoteSubscriberNotificationDefault.quietIncidentEpisodeDescription,
      ),
    ).toBeNull();
  });

  test("sends true when the box is left ticked", async () => {
    await renderNoteForm({ notifyByDefault: true, seedInitialValue: true });

    await writeNote();
    const payload: JSONObject = await submit();

    expect(payload[NOTIFY_FIELD]).toBe(true);
  });

  test("sends false when the user unticks the box", async () => {
    await renderNoteForm({ notifyByDefault: true, seedInitialValue: true });

    await writeNote();
    await toggleNotify();

    expect(notifyCheckbox()).not.toBeChecked();

    const payload: JSONObject = await submit();

    expect(Object.keys(payload)).toContain(NOTIFY_FIELD);
    expect(payload[NOTIFY_FIELD]).toBe(false);
  });
});

describe("the notify flag's default reaches the server on its own", () => {
  /*
   * BasicForm used to apply only a truthy default, so a false default left
   * the value unset and the key never reached the server: that is what made
   * the old feed form seed the flag as an initial value, and the composer
   * always send the flag it shows. BasicForm now applies a default of false
   * too (#4773), so the default alone sends what the box shows.
   */
  test("a false default alone leaves the box unticked and sends false", async () => {
    await renderNoteForm({ notifyByDefault: false, seedInitialValue: false });

    expect(notifyCheckbox()).not.toBeChecked();

    await writeNote();
    const payload: JSONObject = await submit();

    expect(Object.keys(payload)).toContain(NOTIFY_FIELD);
    expect(payload[NOTIFY_FIELD]).toBe(false);
    expect(payload["note"]).toBe(NOTE_TEXT);
  });

  test("a true default alone is applied and sent", async () => {
    await renderNoteForm({ notifyByDefault: true, seedInitialValue: false });

    expect(notifyCheckbox()).toBeChecked();

    await writeNote();
    const payload: JSONObject = await submit();

    expect(payload[NOTIFY_FIELD]).toBe(true);
  });
});

/*
 * The same round trip through what the dashboard itself draws: the composer
 * at the top of the Episode Feed and the one on the episode's Public Notes
 * page, with the note typed in the real markdown editor's source mode.
 */
interface NotePlace {
  name: string;
  // Draws the place, and opens its composer on a public note.
  open: (isNotifyingByDefault: boolean) => Promise<void>;
}

async function openInFeed(isNotifyingByDefault: boolean): Promise<void> {
  const incidentEpisodeId: ObjectID = new ObjectID(EPISODE_ID);

  render(
    <EventPage
      actionLabel="Post Update"
      publicNoteKind={getIncidentEpisodePublicNoteKind({
        incidentEpisodeId,
        isNotifyingByDefault,
      })}
      privateNoteKind={getIncidentEpisodePrivateNoteKind({ incidentEpisodeId })}
      renderFeed={(parts: FeedParts): ReactElement => {
        return (
          <IncidentEpisodeFeedElement
            incidentEpisodeId={incidentEpisodeId}
            {...parts}
          />
        );
      }}
    />,
  );

  await act(async (): Promise<void> => {
    fireEvent.click(await screen.findByTestId("feed-add-public-note"));
  });
}

// The page loads the episode's notify setting, then draws the notes.
async function openOnNotesPage(isNotifyingByDefault: boolean): Promise<void> {
  const episode: IncidentEpisode = new IncidentEpisode();
  episode._id = EPISODE_ID;
  episode.shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated =
    isNotifyingByDefault;
  pageEpisode = episode;

  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockImplementation((): ObjectID => {
      return new ObjectID(EPISODE_ID);
    });

  const project: Project = new Project();
  project._id = PROJECT_ID;

  render(
    <EpisodePublicNote
      pageRoute={new Route("/dashboard/incidents/episodes/public-notes")}
      currentProject={project}
      hasPaymentMethod={true}
    />,
  );

  const prompt: HTMLElement = await screen.findByTestId("note-composer-prompt");

  await act(async (): Promise<void> => {
    fireEvent.click(prompt.querySelector("button")!);
  });
}

const NOTE_PLACES: Array<NotePlace> = [
  { name: "at the top of the Episode Feed", open: openInFeed },
  { name: "on the Public Notes page", open: openOnNotesPage },
];

describe.each(NOTE_PLACES)(
  "what the composer $name posts",
  (place: NotePlace) => {
    function composerNotifyCheckbox(): HTMLInputElement {
      return screen.getByRole("checkbox", {
        name: "Notify status page subscribers",
      }) as HTMLInputElement;
    }

    async function writeAndPost(): Promise<JSONObject> {
      const composer: HTMLElement = await screen.findByTestId("note-composer");

      await act(async (): Promise<void> => {
        fireEvent.click(
          within(composer).getByTitle("Switch to markdown source"),
        );
      });
      await act(async (): Promise<void> => {
        fireEvent.change(
          composer.querySelector("textarea") as HTMLTextAreaElement,
          { target: { value: NOTE_TEXT } },
        );
      });
      await act(async (): Promise<void> => {
        fireEvent.click(within(composer).getByTestId("note-submit"));
      });

      if (!capturedPayload) {
        throw new Error("The composer did not post");
      }

      return capturedPayload;
    }

    test("on a quiet episode, an explicit false, saying why", async () => {
      await place.open(false);

      expect(composerNotifyCheckbox()).not.toBeChecked();
      expect(
        screen.getByText(
          PublicNoteSubscriberNotificationDefault.quietIncidentEpisodeDescription,
        ),
      ).toBeInTheDocument();

      const payload: JSONObject = await writeAndPost();

      expect(payload["note"]).toBe(NOTE_TEXT);
      expect(Object.keys(payload)).toContain(NOTIFY_FIELD);
      expect(payload[NOTIFY_FIELD]).toBe(false);
      expect(payload["incidentEpisodeId"]).toMatchObject({ value: EPISODE_ID });
      expect(payload["projectId"]).toMatchObject({ value: PROJECT_ID });
    });

    test("on an episode that notified, true", async () => {
      await place.open(true);

      expect(composerNotifyCheckbox()).toBeChecked();

      const payload: JSONObject = await writeAndPost();

      expect(payload[NOTIFY_FIELD]).toBe(true);
    });

    test("on an episode that notified, with the box unticked, false", async () => {
      await place.open(true);

      await act(async (): Promise<void> => {
        fireEvent.click(composerNotifyCheckbox());
      });
      const payload: JSONObject = await writeAndPost();

      expect(Object.keys(payload)).toContain(NOTIFY_FIELD);
      expect(payload[NOTIFY_FIELD]).toBe(false);
    });
  },
);

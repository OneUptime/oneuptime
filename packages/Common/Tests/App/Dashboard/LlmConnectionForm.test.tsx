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
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import LlmObservabilityConnection from "../../../Models/DatabaseModels/LlmObservabilityConnection";
import {
  LlmConnectionDefinition,
  getLlmConnectionDefinition,
} from "../../../Types/LlmObservability/LlmConnectionCatalog";
import LlmConnectionProvider from "../../../Types/LlmObservability/LlmConnectionProvider";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID } from "./SideMenuHarness";
import LlmConnectionFormModal from "../../../../App/FeatureSet/Dashboard/src/Components/AI/Connect/LlmConnectionFormModal";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";

/*
 * The connection form, drawn for real (BasicFormModal and its steps):
 *
 *   - it opens on Credentials - no step that only reads aloud - with where
 *     the credential comes from said where it is pasted, and the
 *     provider's step-by-step guide one click away;
 *   - the dialog's description says what arrives once it is connected;
 *   - a provider account's form says OneUptime only reads usage and cost;
 *   - a company tool asks who may read its conversations as two answers in
 *     view, owners and admins picked, and says to tell your people;
 *   - an edit asks for what changes: no "Before you start".
 */

const OPENAI_GUIDE: RegExp = /\/telemetry\/ai-provider-accounts#openai$/;

let createSpy: jest.Spied<typeof ModelAPI.create>;

beforeEach(() => {
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  createSpy = jest
    .spyOn(ModelAPI, "create")
    .mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

function definitionOf(
  provider: LlmConnectionProvider,
): LlmConnectionDefinition {
  return getLlmConnectionDefinition(provider)!;
}

function modal(): HTMLElement {
  return screen.getByTestId("modal");
}

async function openForm(data: {
  provider: LlmConnectionProvider;
  connection?: LlmObservabilityConnection;
  onSaved?: MockFunction;
}): Promise<void> {
  await act(async () => {
    render(
      <LlmConnectionFormModal
        provider={data.provider}
        connection={data.connection}
        onClose={getJestMockFunction()}
        onSaved={data.onSaved || getJestMockFunction()}
      />,
    );
  });
}

async function stepTitles(): Promise<Array<string>> {
  const progress: HTMLElement = await within(modal()).findByRole("navigation", {
    name: "Progress",
  });

  return within(progress)
    .getAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return (item.textContent || "").trim();
    });
}

async function next(): Promise<void> {
  await act(async () => {
    fireEvent.click(within(modal()).getByTestId("modal-footer-next-button"));
  });
}

describe("connecting a provider account", () => {
  test("opens on Credentials: two steps, no step that only reads aloud", async () => {
    await openForm({ provider: LlmConnectionProvider.OpenAI });

    expect(await stepTitles()).toEqual(["Credentials", "Test"]);
    expect(within(modal()).getByText("Connect OpenAI")).toBeInTheDocument();
  });

  test("the description says what arrives; the top of Credentials, where the key comes from", async () => {
    const openAi: LlmConnectionDefinition = definitionOf(
      LlmConnectionProvider.OpenAI,
    );

    await openForm({ provider: LlmConnectionProvider.OpenAI });

    expect(within(modal()).getByTestId("modal-description")).toHaveTextContent(
      openAi.summary,
    );

    const hint: HTMLElement = await within(modal()).findByTestId(
      "llm-connection-credentials-hint",
    );

    expect(hint).toHaveTextContent("Before you start");
    expect(hint).toHaveTextContent(openAi.hint);
    expect(
      within(hint).getByTestId("llm-connection-guide-link"),
    ).toHaveAttribute("target", "_blank");
    expect(
      within(hint)
        .getByTestId("llm-connection-guide-link")
        .getAttribute("href"),
    ).toMatch(OPENAI_GUIDE);
    expect(
      within(hint).getByTestId("llm-connection-reads-only"),
    ).toHaveTextContent("OneUptime only reads usage and cost.");

    // The key is asked for right under it.
    expect(within(modal()).getByPlaceholderText("sk-admin-...")).toBeVisible();
  });

  test("the key is needed before the test", async () => {
    await openForm({ provider: LlmConnectionProvider.OpenAI });
    await stepTitles();

    await next();

    expect(
      within(modal()).queryByTestId("llm-connection-test-panel"),
    ).not.toBeInTheDocument();

    fireEvent.change(within(modal()).getByPlaceholderText("sk-admin-..."), {
      target: { value: "sk-admin-0123456789" },
    });

    await next();

    await waitFor(() => {
      expect(
        within(modal()).getByTestId("llm-connection-test-panel"),
      ).toBeInTheDocument();
    });
    expect(
      within(modal()).getByTestId("modal-footer-submit-button"),
    ).toHaveTextContent("Connect");
  });
});

/*
 * #5547: Cursor's form asks for a team Admin API key, says it brings usage
 * and cost and not conversations, and names the other way Cursor comes in -
 * its OpenTelemetry Export - beside the key, so nobody picks one not
 * knowing of the other.
 */
describe("connecting Cursor", () => {
  test("an Admin API key, usage and cost not conversations, and the OpenTelemetry Export beside it", async () => {
    const cursor: LlmConnectionDefinition = definitionOf(
      LlmConnectionProvider.Cursor,
    );

    await openForm({ provider: LlmConnectionProvider.Cursor });

    expect(await stepTitles()).toEqual(["Credentials", "Test"]);
    expect(within(modal()).getByText("Connect Cursor")).toBeInTheDocument();
    expect(within(modal()).getByTestId("modal-description")).toHaveTextContent(
      "Not what they asked it.",
    );

    const hint: HTMLElement = await within(modal()).findByTestId(
      "llm-connection-credentials-hint",
    );

    expect(hint).toHaveTextContent(cursor.hint);
    expect(
      within(hint)
        .getByTestId("llm-connection-guide-link")
        .getAttribute("href"),
    ).toMatch(/\/telemetry\/ai-provider-accounts#cursor$/);

    const otherWay: HTMLElement = within(hint).getByTestId(
      "llm-connection-other-way",
    );
    const link: HTMLElement = within(otherWay).getByTestId(
      "llm-connection-other-way-link",
    );

    /*
     * Said as an addition, with its guide - not as a step before the key:
     * a footnote under the same rule as what OneUptime does with the key.
     */
    expect(otherWay).toHaveTextContent(
      "Cursor Enterprise can also send the team's usage as it happens, with its OpenTelemetry Export. Read how",
    );
    expect(link).toHaveTextContent("Read how");
    expect(link.getAttribute("href")).toMatch(/\/docs\/telemetry\/cursor$/);
    expect(link).toHaveAttribute("target", "_blank");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");

    const footnotes: HTMLElement = within(hint).getByTestId(
      "llm-connection-footnotes",
    );

    expect(
      Array.from(footnotes.children).map((line: Element) => {
        return line.getAttribute("data-testid");
      }),
    ).toEqual(["llm-connection-reads-only", "llm-connection-other-way"]);

    // A secret, in a password box, under its own name.
    const key: HTMLElement = within(modal()).getByPlaceholderText("crsr_...");

    expect(key).toHaveAttribute("type", "password");
    expect(within(modal()).getByText("Admin API key")).toBeInTheDocument();
  });

  test("another provider's form names no other way", async () => {
    await openForm({ provider: LlmConnectionProvider.OpenAI });

    const hint: HTMLElement = await within(modal()).findByTestId(
      "llm-connection-credentials-hint",
    );

    expect(
      within(hint).queryByTestId("llm-connection-other-way"),
    ).not.toBeInTheDocument();
  });

  test("the key is what is saved, as the Admin API key", async () => {
    const onSaved: MockFunction = getJestMockFunction();

    await openForm({ provider: LlmConnectionProvider.Cursor, onSaved });
    await stepTitles();

    fireEvent.change(within(modal()).getByPlaceholderText("crsr_..."), {
      target: { value: `crsr_${"0a".repeat(32)}` },
    });

    await next();
    await waitFor(() => {
      expect(
        within(modal()).getByTestId("llm-connection-test-panel"),
      ).toBeInTheDocument();
    });

    await act(async () => {
      fireEvent.click(
        within(modal()).getByTestId("modal-footer-submit-button"),
      );
    });

    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledTimes(1);
    });

    const saved: LlmObservabilityConnection = createSpy.mock.calls[0]![0]
      .model as LlmObservabilityConnection;

    expect(saved.provider).toBe(LlmConnectionProvider.Cursor);
    expect(saved.name).toBe("Cursor");
    expect(saved.config).toEqual({});
    expect(JSON.parse(saved.secrets as unknown as string)).toEqual({
      apiKey: `crsr_${"0a".repeat(32)}`,
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
  });
});

describe("connecting a company AI tool", () => {
  test("Credentials, Privacy, Test - and no word about usage and cost", async () => {
    await openForm({ provider: LlmConnectionProvider.ClaudeEnterprise });

    expect(await stepTitles()).toEqual(["Credentials", "Privacy", "Test"]);

    const hint: HTMLElement = await within(modal()).findByTestId(
      "llm-connection-credentials-hint",
    );

    expect(hint).toHaveTextContent(
      definitionOf(LlmConnectionProvider.ClaudeEnterprise).hint,
    );
    expect(
      within(hint).queryByTestId("llm-connection-reads-only"),
    ).not.toBeInTheDocument();
    // With no footnote to make, no rule drawn over nothing.
    expect(
      within(hint).queryByTestId("llm-connection-footnotes"),
    ).not.toBeInTheDocument();
  });

  test("who may read: two answers in view, owners and admins picked; telling your people", async () => {
    await openForm({ provider: LlmConnectionProvider.ClaudeEnterprise });
    await stepTitles();

    fireEvent.change(within(modal()).getByPlaceholderText("sk-ant-api01-..."), {
      target: { value: "sk-ant-api01-0123456789" },
    });

    await next();

    const readers: HTMLElement = await within(modal()).findByTestId(
      "llm-connection-readers",
    );
    const admins: HTMLElement = within(readers).getByRole("radio", {
      name: "Project Owners and Project Admins",
    });
    const everyone: HTMLElement = within(readers).getByRole("radio", {
      name: "Everyone who can read AI calls",
    });

    expect(admins).toBeChecked();
    expect(everyone).not.toBeChecked();
    expect(readers).toHaveTextContent(
      "Everyone else in the project sees none of these conversations, anywhere in OneUptime.",
    );
    expect(readers).toHaveTextContent(
      "Everyone who may read the project's traces.",
    );
    expect(
      within(modal()).getByTestId("llm-tell-your-people"),
    ).toBeInTheDocument();
  });

  test("the answer picked is what is saved", async () => {
    const onSaved: MockFunction = getJestMockFunction();

    await openForm({
      provider: LlmConnectionProvider.ClaudeEnterprise,
      onSaved,
    });
    await stepTitles();

    fireEvent.change(within(modal()).getByPlaceholderText("sk-ant-api01-..."), {
      target: { value: "sk-ant-api01-0123456789" },
    });

    await next();

    fireEvent.click(
      within(
        await within(modal()).findByTestId("llm-connection-readers"),
      ).getByRole("radio", { name: "Everyone who can read AI calls" }),
    );

    await next();

    await act(async () => {
      fireEvent.click(
        within(modal()).getByTestId("modal-footer-submit-button"),
      );
    });

    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledTimes(1);
    });

    const model: LlmObservabilityConnection = createSpy.mock.calls[0]![0]
      .model as LlmObservabilityConnection;

    expect(model.provider).toBe(LlmConnectionProvider.ClaudeEnterprise);
    expect(model.conversationReaders).toBe("everyone");
    expect(model.storeConversationText).toBe(true);
    expect(onSaved).toHaveBeenCalledTimes(1);
  });
});

describe("editing a connection", () => {
  test("asks for what changes: no 'Before you start', the key left as it is", async () => {
    const connection: LlmObservabilityConnection =
      new LlmObservabilityConnection();
    connection._id = "20000000-0000-4000-8000-000000000001";
    connection.name = "OpenAI production";
    connection.provider = LlmConnectionProvider.OpenAI;
    connection.config = {};

    await openForm({ provider: LlmConnectionProvider.OpenAI, connection });

    expect(await stepTitles()).toEqual(["Credentials", "Test"]);
    expect(
      within(modal()).getByText("Edit OpenAI production"),
    ).toBeInTheDocument();
    expect(
      within(modal()).queryByTestId("llm-connection-credentials-hint"),
    ).not.toBeInTheDocument();
    expect(
      within(modal()).getByPlaceholderText("Unchanged"),
    ).toBeInTheDocument();
  });
});

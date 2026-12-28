import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import * as React from "react";
import { I18nextProvider } from "react-i18next";
import ShownOnceSecretModal, {
  SHOWN_ONCE_COPY_ENV_TEST_ID,
  SHOWN_ONCE_COPY_HEADER_TEST_ID,
  SHOWN_ONCE_SECRET_COPY,
  SHOWN_ONCE_SECRET_TEST_ID,
  SHOWN_ONCE_SECRET_VALUE_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID,
  SHOWN_ONCE_SNIPPET_ENV_TEST_ID,
  SHOWN_ONCE_SNIPPET_HEADER_TEST_ID,
  SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID,
  ShownOnceSecretSnippet,
  getApiKeyShownOnceSnippets,
  getBearerTokenShownOnceSnippets,
} from "../../../../UI/Components/ShownOnceSecret/ShownOnceSecretModal";
import Clipboard from "../../../../UI/Utils/Clipboard";

const englishI18n: i18n = createInstance();

beforeAll(async () => {
  await englishI18n.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: {} } },
    interpolation: { escapeValue: false },
  });
});

const EnglishWrapper: (props: {
  children?: React.ReactNode;
}) => React.ReactElement = ({
  children,
}: {
  children?: React.ReactNode;
}): React.ReactElement => {
  return <I18nextProvider i18n={englishI18n}>{children}</I18nextProvider>;
};

describe("ShownOnceSecretModal snippet helpers (#12123)", () => {
  test("getApiKeyShownOnceSnippets returns ApiKey header and ONEUPTIME_API_KEY env snippet", () => {
    const snippets: Array<ShownOnceSecretSnippet> =
      getApiKeyShownOnceSnippets("key-123-abc");

    expect(snippets).toEqual([
      {
        label: SHOWN_ONCE_SECRET_COPY.httpHeaderLabel,
        value: "ApiKey: key-123-abc",
        testId: SHOWN_ONCE_SNIPPET_HEADER_TEST_ID,
        copyTestId: SHOWN_ONCE_COPY_HEADER_TEST_ID,
      },
      {
        label: SHOWN_ONCE_SECRET_COPY.envVarLabel,
        value: 'export ONEUPTIME_API_KEY="key-123-abc"',
        testId: SHOWN_ONCE_SNIPPET_ENV_TEST_ID,
        copyTestId: SHOWN_ONCE_COPY_ENV_TEST_ID,
      },
    ]);
  });

  test("getApiKeyShownOnceSnippets escapes double-quoted shell metacharacters", () => {
    const snippets: Array<ShownOnceSecretSnippet> =
      getApiKeyShownOnceSnippets('a"b$c`d\\e');

    expect(snippets[0]?.value).toBe('ApiKey: a"b$c`d\\e');
    expect(snippets[1]?.value).toBe(
      'export ONEUPTIME_API_KEY="a\\"b\\$c\\`d\\\\e"',
    );
  });

  test("getApiKeyShownOnceSnippets returns empty array for empty secret", () => {
    expect(getApiKeyShownOnceSnippets("")).toEqual([]);
  });

  test("getBearerTokenShownOnceSnippets returns only Authorization: Bearer header snippet", () => {
    const snippets: Array<ShownOnceSecretSnippet> =
      getBearerTokenShownOnceSnippets("scim-token-xyz");

    expect(snippets).toEqual([
      {
        label: SHOWN_ONCE_SECRET_COPY.httpHeaderLabel,
        value: "Authorization: Bearer scim-token-xyz",
        testId: SHOWN_ONCE_SNIPPET_HEADER_TEST_ID,
        copyTestId: SHOWN_ONCE_COPY_HEADER_TEST_ID,
      },
    ]);
    expect(
      snippets.some((snippet: ShownOnceSecretSnippet): boolean => {
        return (
          snippet.value.includes("ApiKey") ||
          snippet.value.includes("ONEUPTIME_API_KEY")
        );
      }),
    ).toBe(false);
  });

  test("getBearerTokenShownOnceSnippets returns empty array for empty token", () => {
    expect(getBearerTokenShownOnceSnippets("")).toEqual([]);
  });
});

describe("ShownOnceSecretModal (#12123)", () => {
  let copySpy: SpyInstance<typeof Clipboard.copyToClipboard>;

  beforeEach(() => {
    copySpy = jest.spyOn(Clipboard, "copyToClipboard").mockResolvedValue(true);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("omits quick-copy snippets by default for generic secrets", () => {
    const onDone: Mock<() => void> = jest.fn();

    render(
      <ShownOnceSecretModal
        title="Copy the Feed's Secret"
        description="Save it now."
        secret="feed-secret-999"
        doneButtonText="Done"
        onDone={onDone}
      />,
      { wrapper: EnglishWrapper },
    );

    const dialog: HTMLElement = screen.getByRole("dialog");

    expect(
      within(dialog).getByTestId(SHOWN_ONCE_SECRET_TEST_ID),
    ).toContainElement(
      within(dialog).getByTestId(SHOWN_ONCE_SECRET_VALUE_TEST_ID),
    );
    expect(
      within(dialog).getByTestId(SHOWN_ONCE_SECRET_VALUE_TEST_ID),
    ).toHaveTextContent("feed-secret-999");
    expect(
      within(dialog).getByTestId(SHOWN_ONCE_SECRET_VALUE_TEST_ID),
    ).toHaveAttribute("dir", "ltr");

    // No quick-copy toggle or API-key instructions rendered when snippets is omitted.
    expect(
      screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID),
    ).not.toBeInTheDocument();
    expect(dialog.textContent).not.toContain("ApiKey");
    expect(dialog.textContent).not.toContain("ONEUPTIME_API_KEY");
    expect(dialog.textContent).not.toContain(
      SHOWN_ONCE_SECRET_COPY.showSnippets,
    );
  });

  test("omits quick-copy snippets when snippets is empty or contains only blank values", () => {
    const onDone: Mock<() => void> = jest.fn();

    const { rerender } = render(
      <ShownOnceSecretModal
        title="Copy Secret"
        description="Save it now."
        secret="secret-empty-list"
        snippets={[]}
        doneButtonText="Done"
        onDone={onDone}
      />,
      { wrapper: EnglishWrapper },
    );

    expect(
      screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID),
    ).not.toBeInTheDocument();

    rerender(
      <ShownOnceSecretModal
        title="Copy Secret"
        description="Save it now."
        secret="secret-blank-value"
        snippets={[
          { label: SHOWN_ONCE_SECRET_COPY.httpHeaderLabel, value: "" },
        ]}
        doneButtonText="Done"
        onDone={onDone}
      />,
    );

    expect(
      screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("renders opt-in API key snippets, toggles disclosure accessibly, and marks secret copied on snippet copy", async () => {
    const onDone: Mock<() => void> = jest.fn();
    const secret: string = "api-key-secret-42";

    render(
      <ShownOnceSecretModal
        title="Copy Your API Key"
        description="Save it now."
        secret={secret}
        snippets={getApiKeyShownOnceSnippets(secret)}
        doneButtonText="Done"
        onDone={onDone}
      />,
      { wrapper: EnglishWrapper },
    );

    const toggle: HTMLElement = screen.getByTestId(
      SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID,
    );

    expect(toggle).toHaveAttribute("type", "button");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).not.toHaveAttribute("aria-controls");
    expect(toggle).toHaveTextContent(SHOWN_ONCE_SECRET_COPY.showSnippets);
    expect(
      screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID),
    ).not.toBeInTheDocument();

    // Trigger uncopied warning first.
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onDone).not.toHaveBeenCalled();
    expect(
      screen.getByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: SHOWN_ONCE_SECRET_COPY.doneAnyway }),
    ).toBeInTheDocument();

    // Expand snippets.
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveAttribute(
      "aria-controls",
      SHOWN_ONCE_SNIPPETS_TEST_ID,
    );
    expect(toggle).toHaveTextContent(SHOWN_ONCE_SECRET_COPY.hideSnippets);

    const panel: HTMLElement = screen.getByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID);

    const headerCode: HTMLElement = within(panel).getByTestId(
      SHOWN_ONCE_SNIPPET_HEADER_TEST_ID,
    );
    const envCode: HTMLElement = within(panel).getByTestId(
      SHOWN_ONCE_SNIPPET_ENV_TEST_ID,
    );

    expect(headerCode).toHaveTextContent(`ApiKey: ${secret}`);
    expect(headerCode).toHaveAttribute("dir", "ltr");
    expect(envCode).toHaveTextContent(`export ONEUPTIME_API_KEY="${secret}"`);
    expect(envCode).toHaveAttribute("dir", "ltr");

    // Copying the shell env snippet copies exact value and clears the uncopied warning.
    await act(async () => {
      fireEvent.click(within(panel).getByTestId(SHOWN_ONCE_COPY_ENV_TEST_ID));
    });

    expect(copySpy).toHaveBeenCalledWith(
      `export ONEUPTIME_API_KEY="${secret}"`,
    );
    expect(
      screen.queryByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Done" })).toBeInTheDocument();

    // Collapse snippets again.
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID),
    ).not.toBeInTheDocument();

    // Clicking Done now dismisses immediately without nagging.
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  test("renders Bearer token snippet without API-key instructions and marks copied on copy", async () => {
    const onDone: Mock<() => void> = jest.fn();
    const token: string = "scim-bearer-token-abc";

    render(
      <ShownOnceSecretModal
        title="Copy Your Bearer Token"
        description="Paste into your IdP."
        secret={token}
        snippets={getBearerTokenShownOnceSnippets(token)}
        doneButtonText="Done"
        onDone={onDone}
      />,
      { wrapper: EnglishWrapper },
    );

    fireEvent.click(screen.getByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID));

    const panel: HTMLElement = screen.getByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID);

    expect(
      within(panel).getByTestId(SHOWN_ONCE_SNIPPET_HEADER_TEST_ID),
    ).toHaveTextContent(`Authorization: Bearer ${token}`);
    expect(
      within(panel).getByTestId(SHOWN_ONCE_SNIPPET_HEADER_TEST_ID),
    ).toHaveAttribute("dir", "ltr");
    expect(
      within(panel).queryByTestId(SHOWN_ONCE_SNIPPET_ENV_TEST_ID),
    ).not.toBeInTheDocument();
    expect(panel.textContent).not.toContain("ApiKey");
    expect(panel.textContent).not.toContain("ONEUPTIME_API_KEY");

    await act(async () => {
      fireEvent.click(
        within(panel).getByTestId(SHOWN_ONCE_COPY_HEADER_TEST_ID),
      );
    });

    expect(copySpy).toHaveBeenCalledWith(`Authorization: Bearer ${token}`);

    // Because snippet was copied, Done closes on first click.
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  test("does not mark secret as copied when clipboard copy fails", async () => {
    copySpy.mockResolvedValue(false);
    const onDone: Mock<() => void> = jest.fn();

    render(
      <ShownOnceSecretModal
        title="Copy Your Bearer Token"
        description="Save it now."
        secret="token-copy-fail"
        snippets={getBearerTokenShownOnceSnippets("token-copy-fail")}
        doneButtonText="Done"
        onDone={onDone}
      />,
      { wrapper: EnglishWrapper },
    );

    fireEvent.click(screen.getByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID));

    await act(async () => {
      fireEvent.click(screen.getByTestId(SHOWN_ONCE_COPY_HEADER_TEST_ID));
    });

    // Clipboard failed, so Done still asks to confirm before discarding.
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onDone).not.toHaveBeenCalled();
    expect(
      screen.getByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
    ).toBeInTheDocument();
  });

  test("copying the raw secret clears the uncopied guard without needing snippets", async () => {
    const onDone: Mock<() => void> = jest.fn();

    render(
      <ShownOnceSecretModal
        title="Copy Secret"
        description="Save it now."
        secret="raw-secret-only"
        doneButtonText="Done"
        onDone={onDone}
      />,
      { wrapper: EnglishWrapper },
    );

    const secretBox: HTMLElement = screen.getByTestId(
      SHOWN_ONCE_SECRET_TEST_ID,
    );

    await act(async () => {
      fireEvent.click(within(secretBox).getByRole("button", { name: "Copy" }));
    });

    expect(copySpy).toHaveBeenCalledWith("raw-secret-only");

    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  test("resets copied state, warning, and snippets toggle when secret changes while mounted", async () => {
    const onDone: Mock<() => void> = jest.fn();

    const { rerender } = render(
      <ShownOnceSecretModal
        title="Copy Your API Key"
        description="Save it now."
        secret="first-secret"
        snippets={getApiKeyShownOnceSnippets("first-secret")}
        doneButtonText="Done"
        onDone={onDone}
      />,
      { wrapper: EnglishWrapper },
    );

    fireEvent.click(screen.getByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID));
    expect(screen.getByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID)).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(screen.getByTestId(SHOWN_ONCE_COPY_HEADER_TEST_ID));
    });

    rerender(
      <ShownOnceSecretModal
        title="Copy Your API Key"
        description="Save it now."
        secret="second-secret"
        snippets={getApiKeyShownOnceSnippets("second-secret")}
        doneButtonText="Done"
        onDone={onDone}
      />,
    );

    // Snippets panel collapsed again and copied state reset for the new secret.
    expect(
      screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onDone).not.toHaveBeenCalled();
    expect(
      screen.getByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
    ).toBeInTheDocument();
  });

  test("translates snippet UI labels while keeping code values verbatim and LTR on RTL locales", async () => {
    const persianI18n: i18n = createInstance();
    await persianI18n.init({
      lng: "fa",
      fallbackLng: "en",
      resources: {
        fa: {
          translation: {
            [SHOWN_ONCE_SECRET_COPY.showSnippets]: "نمایش قطعات کپی سریع",
            [SHOWN_ONCE_SECRET_COPY.hideSnippets]: "پنهان کردن قطعات کپی سریع",
            [SHOWN_ONCE_SECRET_COPY.httpHeaderLabel]: "سربرگ HTTP",
          },
        },
      },
      interpolation: { escapeValue: false },
    });

    render(
      <I18nextProvider i18n={persianI18n}>
        <ShownOnceSecretModal
          title="Copy Your Bearer Token"
          description="Save it now."
          secret="rtl-token-123"
          snippets={getBearerTokenShownOnceSnippets("rtl-token-123")}
          doneButtonText="Done"
          onDone={jest.fn()}
        />
      </I18nextProvider>,
    );

    const toggle: HTMLElement = screen.getByTestId(
      SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID,
    );
    expect(toggle).toHaveTextContent("نمایش قطعات کپی سریع");

    fireEvent.click(toggle);
    expect(toggle).toHaveTextContent("پنهان کردن قطعات کپی سریع");

    const panel: HTMLElement = screen.getByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID);
    expect(panel).toHaveTextContent("سربرگ HTTP");

    const code: HTMLElement = within(panel).getByTestId(
      SHOWN_ONCE_SNIPPET_HEADER_TEST_ID,
    );
    expect(code).toHaveAttribute("dir", "ltr");
    expect(code).toHaveTextContent("Authorization: Bearer rtl-token-123");
  });
});

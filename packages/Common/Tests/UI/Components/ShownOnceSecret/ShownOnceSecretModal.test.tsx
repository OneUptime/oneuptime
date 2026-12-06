import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";
import ShownOnceSecretModal, {
  getApiKeyShownOnceSnippets,
  getBearerTokenShownOnceSnippets,
  SHOWN_ONCE_SECRET_COPY,
  SHOWN_ONCE_SECRET_VALUE_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID,
  SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID,
} from "../../../../UI/Components/ShownOnceSecret/ShownOnceSecretModal";
import Clipboard from "../../../../UI/Utils/Clipboard";

describe("ShownOnceSecretModal (#12003, #12123)", () => {
  beforeEach(() => {
    jest.spyOn(Clipboard, "copyToClipboard").mockResolvedValue(true);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  describe("default generic secret (no snippets prop)", () => {
    test("omits quick-copy snippets and never renders API-key instructions", () => {
      render(
        <ShownOnceSecretModal
          title="Copy Your Feed Secret"
          description="Save it now."
          secret="bf_secret_987654"
          doneButtonText="Done"
          onDone={jest.fn()}
        />,
      );

      const secretValue: HTMLElement = screen.getByTestId(
        SHOWN_ONCE_SECRET_VALUE_TEST_ID,
      );
      expect(secretValue).toHaveTextContent("bf_secret_987654");
      expect(secretValue).toHaveAttribute("dir", "ltr");

      expect(
        screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID),
      ).toBeNull();
      expect(screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID)).toBeNull();
      expect(document.body.textContent).not.toContain("ApiKey:");
      expect(document.body.textContent).not.toContain("ONEUPTIME_API_KEY");
    });

    test("also omits quick-copy snippets when an empty snippets array is passed", () => {
      render(
        <ShownOnceSecretModal
          title="Copy Secret"
          description="Save it now."
          secret="generic_secret_empty"
          doneButtonText="Done"
          snippets={[]}
          onDone={jest.fn()}
        />,
      );

      expect(
        screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID),
      ).toBeNull();
      expect(screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID)).toBeNull();
    });

    test("warns once when Done is clicked before copying, then allows Done anyway", () => {
      const onDone: Mock = jest.fn();

      render(
        <ShownOnceSecretModal
          title="Copy Secret"
          description="Save it now."
          secret="bf_secret_987654"
          doneButtonText="Done"
          onDone={onDone}
        />,
      );

      fireEvent.click(screen.getByRole("button", { name: "Done" }));
      expect(onDone).not.toHaveBeenCalled();
      expect(
        screen.getByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
      ).toBeInTheDocument();

      fireEvent.click(
        screen.getByRole("button", {
          name: SHOWN_ONCE_SECRET_COPY.doneAnyway,
        }),
      );
      expect(onDone).toHaveBeenCalledTimes(1);
    });

    test("copying the raw secret clears the uncopied warning and lets Done dismiss immediately", async () => {
      const onDone: Mock = jest.fn();

      render(
        <ShownOnceSecretModal
          title="Copy Secret"
          description="Save it now."
          secret="bf_secret_987654"
          doneButtonText="Done"
          onDone={onDone}
        />,
      );

      fireEvent.click(screen.getByRole("button", { name: "Done" }));
      expect(
        screen.getByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
      ).toBeInTheDocument();

      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: /Copy/ }));
      });

      expect(Clipboard.copyToClipboard).toHaveBeenCalledWith(
        "bf_secret_987654",
      );
      expect(
        screen.queryByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
      ).toBeNull();

      fireEvent.click(screen.getByRole("button", { name: "Done" }));
      expect(onDone).toHaveBeenCalledTimes(1);
    });
  });

  describe("API-key snippets (getApiKeyShownOnceSnippets)", () => {
    test("renders ApiKey header and ONEUPTIME_API_KEY snippets collapsed by default and copies both", async () => {
      const onDone: Mock = jest.fn();
      const secret: string = "ou_api_key_abc123";

      render(
        <ShownOnceSecretModal
          title="Copy Your API Key"
          description="Save it now."
          secret={secret}
          snippets={getApiKeyShownOnceSnippets(secret)}
          doneButtonText="Done"
          onDone={onDone}
        />,
      );

      const toggle: HTMLElement = screen.getByTestId(
        SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID,
      );
      expect(toggle).toHaveAttribute("aria-expanded", "false");
      expect(screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID)).toBeNull();

      fireEvent.click(toggle);
      expect(toggle).toHaveAttribute("aria-expanded", "true");

      const snippets: HTMLElement = screen.getByTestId(
        SHOWN_ONCE_SNIPPETS_TEST_ID,
      );
      const headerCode: HTMLElement = within(snippets).getByTestId(
        "shown-once-snippet-header",
      );
      const envCode: HTMLElement = within(snippets).getByTestId(
        "shown-once-snippet-env",
      );

      expect(headerCode).toHaveTextContent(`ApiKey: ${secret}`);
      expect(headerCode).toHaveAttribute("dir", "ltr");
      expect(envCode).toHaveTextContent(`export ONEUPTIME_API_KEY="${secret}"`);
      expect(envCode).toHaveAttribute("dir", "ltr");

      await act(async () => {
        fireEvent.click(within(snippets).getByTestId("shown-once-copy-header"));
      });
      expect(Clipboard.copyToClipboard).toHaveBeenCalledWith(
        `ApiKey: ${secret}`,
      );

      await act(async () => {
        fireEvent.click(within(snippets).getByTestId("shown-once-copy-env"));
      });
      expect(Clipboard.copyToClipboard).toHaveBeenCalledWith(
        `export ONEUPTIME_API_KEY="${secret}"`,
      );

      // Toggling collapses the panel again.
      fireEvent.click(toggle);
      expect(toggle).toHaveAttribute("aria-expanded", "false");
      expect(screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID)).toBeNull();

      // Copying a snippet counts as copying the secret so Done closes immediately.
      fireEvent.click(screen.getByRole("button", { name: "Done" }));
      expect(onDone).toHaveBeenCalledTimes(1);
    });
  });

  describe("Bearer token snippets (getBearerTokenShownOnceSnippets)", () => {
    test("renders Authorization: Bearer header only and never API-key snippets", async () => {
      const onDone: Mock = jest.fn();
      const token: string = "scim_bearer_token_xyz789";

      render(
        <ShownOnceSecretModal
          title="Copy Your Bearer Token"
          description="Paste it into your identity provider."
          secret={token}
          snippets={getBearerTokenShownOnceSnippets(token)}
          doneButtonText="Done"
          onDone={onDone}
        />,
      );

      fireEvent.click(screen.getByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID));

      const snippets: HTMLElement = screen.getByTestId(
        SHOWN_ONCE_SNIPPETS_TEST_ID,
      );
      expect(
        within(snippets).getByTestId("shown-once-snippet-header"),
      ).toHaveTextContent(`Authorization: Bearer ${token}`);
      expect(
        within(snippets).getByTestId("shown-once-snippet-header"),
      ).toHaveAttribute("dir", "ltr");
      expect(snippets.textContent).not.toContain("ApiKey:");
      expect(snippets.textContent).not.toContain("ONEUPTIME_API_KEY");
      expect(
        within(snippets).queryByTestId("shown-once-snippet-env"),
      ).toBeNull();

      await act(async () => {
        fireEvent.click(within(snippets).getByTestId("shown-once-copy-header"));
      });

      expect(Clipboard.copyToClipboard).toHaveBeenCalledWith(
        `Authorization: Bearer ${token}`,
      );

      fireEvent.click(screen.getByRole("button", { name: "Done" }));
      expect(onDone).toHaveBeenCalledTimes(1);
    });
  });

  describe("custom caller-supplied snippets", () => {
    test("renders and copies arbitrary snippets passed by callers", async () => {
      render(
        <ShownOnceSecretModal
          title="Copy Token"
          description="Save it now."
          secret="custom_tok_42"
          snippets={[
            {
              label: SHOWN_ONCE_SECRET_COPY.httpHeaderLabel,
              value: "X-Feed-Token: custom_tok_42",
              dataTestId: "custom-snippet-value",
              copyButtonTestId: "custom-snippet-copy",
            },
          ]}
          doneButtonText="Done"
          onDone={jest.fn()}
        />,
      );

      fireEvent.click(screen.getByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID));

      expect(screen.getByTestId("custom-snippet-value")).toHaveTextContent(
        "X-Feed-Token: custom_tok_42",
      );

      await act(async () => {
        fireEvent.click(screen.getByTestId("custom-snippet-copy"));
      });

      expect(Clipboard.copyToClipboard).toHaveBeenCalledWith(
        "X-Feed-Token: custom_tok_42",
      );
    });
  });
});

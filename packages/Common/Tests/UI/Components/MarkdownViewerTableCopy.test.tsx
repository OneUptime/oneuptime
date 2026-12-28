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
} from "@testing-library/react";
import React from "react";
import MarkdownViewer, {
  extractMarkdownTableTsv,
} from "../../../UI/Components/Markdown.tsx/MarkdownViewer";

jest.mock("react-markdown", () => {
  return {
    __esModule: true,
    default: (props: { components?: MockComponents }): React.ReactElement => {
      return mockRenderTree(props.components || {});
    },
    defaultUrlTransform: (url: string): string => {
      return url;
    },
  };
});

jest.mock("react-syntax-highlighter/dist/esm/prism-light", () => {
  const react: typeof React = jest.requireActual("react") as typeof React;
  const Highlighter: {
    (props: Record<string, unknown>): React.ReactElement;
    registerLanguage: () => void;
  } = Object.assign(
    (props: Record<string, unknown>): React.ReactElement => {
      return react.createElement(
        "pre",
        {},
        react.createElement("code", {}, props["children"] as React.ReactNode),
      );
    },
    {
      registerLanguage: (): void => {},
    },
  );
  return { __esModule: true, default: Highlighter, vscDarkPlus: {} };
});

type MockComponents = Record<string, React.ElementType>;
type TreeBuilder = (components: MockComponents) => React.ReactElement;

const mockTreeState: { build: TreeBuilder | null } = { build: null };

function mockRenderTree(components: MockComponents): React.ReactElement {
  if (!mockTreeState.build) {
    return <div />;
  }
  return mockTreeState.build(components);
}

type WriteTextMock = ReturnType<
  typeof jest.fn<(text: string) => Promise<void>>
>;

const originalExecCommand: PropertyDescriptor | undefined =
  Object.getOwnPropertyDescriptor(document, "execCommand");

function installClipboard(writeText: WriteTextMock | undefined): void {
  Object.defineProperty(navigator, "clipboard", {
    value: writeText ? { writeText } : undefined,
    configurable: true,
  });
}

function installExecCommand(
  execCommand: ((command: string) => boolean) | undefined,
): void {
  Object.defineProperty(document, "execCommand", {
    value: execCommand,
    configurable: true,
    writable: true,
  });
}

function renderSampleTable(): void {
  mockTreeState.build = (components: MockComponents): React.ReactElement => {
    const Table: React.ElementType = components["table"] as React.ElementType;
    const Thead: React.ElementType = components["thead"] as React.ElementType;
    const Tbody: React.ElementType = components["tbody"] as React.ElementType;
    const Tr: React.ElementType = components["tr"] as React.ElementType;
    const Th: React.ElementType = components["th"] as React.ElementType;
    const Td: React.ElementType = components["td"] as React.ElementType;

    return (
      <Table>
        <Thead>
          <Tr>
            <Th>Service</Th>
            <Th>P95 Latency</Th>
            <Th>Error Rate</Th>
          </Tr>
        </Thead>
        <Tbody>
          <Tr>
            <Td>checkout-api</Td>
            <Td>412 ms</Td>
            <Td>2.4%</Td>
          </Tr>
          <Tr>
            <Td>payments-worker</Td>
            <Td>88 ms</Td>
            <Td>0.1%</Td>
          </Tr>
        </Tbody>
      </Table>
    );
  };

  render(<MarkdownViewer text="(table)" />);
}

beforeEach(() => {
  jest.useFakeTimers();
  installExecCommand(undefined);
});

afterEach(() => {
  cleanup();
  mockTreeState.build = null;
  jest.useRealTimers();
  window.getSelection()?.removeAllRanges();
  installClipboard(undefined);

  if (originalExecCommand) {
    Object.defineProperty(document, "execCommand", originalExecCommand);
  } else {
    installExecCommand(undefined);
  }
});

describe("MarkdownViewer GFM table scrolling & Copy table", () => {
  test("wraps tables in an overflow-x-auto scroll container rather than hard-clipping overflow-hidden", () => {
    renderSampleTable();

    const scrollWrapper: HTMLElement = screen.getByTestId(
      "markdown-table-scroll",
    );
    expect(scrollWrapper.className).toContain("overflow-x-auto");
    expect(scrollWrapper.className).not.toContain("overflow-hidden");
    expect(scrollWrapper.parentElement?.className).not.toContain(
      "overflow-hidden",
    );
  });

  test("Copy table extracts clean TSV and writes through Clipboard.copyToClipboard", async () => {
    const writeText: WriteTextMock = jest.fn<(text: string) => Promise<void>>(
      async (): Promise<void> => {},
    );
    installClipboard(writeText);
    renderSampleTable();

    const button: HTMLElement = screen.getByTestId("markdown-table-copy");
    expect(button).toHaveTextContent("Copy table");
    expect(button.closest("[data-markdown-ignore='true']")).not.toBeNull();

    await act(async () => {
      fireEvent.click(button);
    });

    expect(writeText).toHaveBeenCalledWith(
      [
        "Service\tP95 Latency\tError Rate",
        "checkout-api\t412 ms\t2.4%",
        "payments-worker\t88 ms\t0.1%",
      ].join("\n"),
    );
    expect(button).toHaveTextContent("Copied!");
    expect(button).toHaveAttribute("data-copy-state", "copied");
  });

  test("refused table copy reports Copy failed and selects the table for manual copy", async () => {
    installClipboard(
      jest.fn<(text: string) => Promise<void>>(async (): Promise<void> => {
        throw new DOMException("Denied", "NotAllowedError");
      }),
    );
    installExecCommand((): boolean => {
      return false;
    });
    renderSampleTable();

    const button: HTMLElement = screen.getByTestId("markdown-table-copy");
    await act(async () => {
      fireEvent.click(button);
    });

    expect(button).toHaveTextContent("Copy failed");
    expect(button).toHaveAttribute("data-copy-state", "failed");
    expect(window.getSelection()?.toString()).toContain("checkout-api");
  });

  test("extractMarkdownTableTsv normalizes multiline cell whitespace", () => {
    const table: HTMLTableElement = document.createElement("table");
    table.innerHTML =
      "<thead><tr><th>Col\n A</th><th>Col\tB</th></tr></thead><tbody><tr><td>  line 1\n  line 2  </td><td>ok</td></tr></tbody>";

    expect(extractMarkdownTableTsv(table)).toBe(
      "Col A\tCol B\nline 1 line 2\tok",
    );
  });
});

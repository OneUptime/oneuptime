import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, waitFor } from "@testing-library/react";
import React from "react";

/*
 * A CODE BLOCK LOADS ITS HIGHLIGHTER WHEN IT SHOWS CODE (#12635).
 *
 * CodeBlock imported highlight.js's core and grammars (LanguageRegistry)
 * statically, and Detail draws its code fields with CodeBlock: every page
 * that draws a table, a list or a record's card downloaded them, whether
 * any field held code or not. CodeBlock loads them the first time it shows
 * code now. These draw the real CodeBlock and Detail; the registry is the
 * real one, counted as it loads. The cases run in order: the first holds
 * that nothing loads it before a code block shows code, which the static
 * import did as CodeBlock's module loaded.
 */

interface RegistryLoads {
  count: number;
}

const registryLoads: () => RegistryLoads = (): RegistryLoads => {
  const holder: { codeBlockRegistryLoads?: RegistryLoads } =
    globalThis as unknown as { codeBlockRegistryLoads?: RegistryLoads };

  if (!holder.codeBlockRegistryLoads) {
    holder.codeBlockRegistryLoads = { count: 0 };
  }

  return holder.codeBlockRegistryLoads;
};

jest.mock("../../../UI/Components/CodeBlock/LanguageRegistry", () => {
  const holder: { codeBlockRegistryLoads?: { count: number } } =
    globalThis as unknown as { codeBlockRegistryLoads?: { count: number } };

  if (!holder.codeBlockRegistryLoads) {
    holder.codeBlockRegistryLoads = { count: 0 };
  }

  holder.codeBlockRegistryLoads.count++;

  return jest.requireActual(
    "../../../UI/Components/CodeBlock/LanguageRegistry",
  );
});

import CodeBlock, {
  loadCodeBlockHighlighter,
} from "../../../UI/Components/CodeBlock/CodeBlock";
import Detail from "../../../UI/Components/Detail/Detail";
import Field from "../../../UI/Components/Detail/Field";
import FieldType from "../../../UI/Components/Types/FieldType";

const JSON_SOURCE: string = '{\n  "name": "api",\n  "port": 8080\n}';

// The code element of the only code block on the page.
const codeElement: () => HTMLElement = (): HTMLElement => {
  const code: HTMLElement | null = document.querySelector("pre code");

  expect(code).not.toBeNull();

  return code!;
};

const tokens: (code: HTMLElement) => number = (code: HTMLElement): number => {
  return code.querySelectorAll('[class*="hljs-"]').length;
};

afterEach(() => {
  cleanup();
});

describe("CodeBlock's highlighter", () => {
  test("is not loaded with CodeBlock, Detail or a block that holds an element rather than code", () => {
    render(
      <CodeBlock
        code={<span data-testid="not-code">A note, not code</span>}
        language="json"
      />,
    );

    expect(document.querySelector('[data-testid="not-code"]')).not.toBeNull();
    expect(registryLoads().count).toBe(0);
  });

  test("a block shows its code at once, plain, and in colour once the highlighter is there", async () => {
    render(<CodeBlock code={JSON_SOURCE} language="json" />);

    // The first frame: the code as written, in the themed box, no tokens yet.
    const firstFrame: HTMLElement = codeElement();

    expect(firstFrame.textContent).toBe(JSON_SOURCE);
    expect(firstFrame).toHaveClass("hljs");
    expect(firstFrame).toHaveClass("language-json");
    expect(tokens(firstFrame)).toBe(0);

    await waitFor(() => {
      expect(tokens(codeElement())).toBeGreaterThan(0);
    });

    // The same characters in the same order, now as hljs tokens.
    expect(codeElement().textContent).toBe(JSON_SOURCE);
    expect(codeElement().querySelector(".hljs-attr")?.textContent).toBe(
      '"name"',
    );
    expect(registryLoads().count).toBe(1);
  });

  test("a block drawn once it is there is in colour from its first frame, and it loaded once", () => {
    render(<CodeBlock code={JSON_SOURCE} language="json" />);

    expect(tokens(codeElement())).toBeGreaterThan(0);
    expect(registryLoads().count).toBe(1);
  });

  test("a language it has no grammar for stays plain, every character as written", () => {
    const script: string =
      "Get-Service | Where-Object { $_.Status -eq 'Running' }";

    render(<CodeBlock code={script} language="powershell" />);

    expect(codeElement().textContent).toBe(script);
    expect(tokens(codeElement())).toBe(0);
  });

  test("a wrapped block's lines are in colour, each line as written", () => {
    render(
      <CodeBlock code={JSON_SOURCE} language="json" wrapLongLines={true} />,
    );

    const lines: Array<Element> = Array.from(
      codeElement().querySelectorAll(":scope > span"),
    );

    expect(lines).toHaveLength(4);
    expect(lines[1]!.querySelector(".hljs-attr")?.textContent).toBe('"name"');
    expect(codeElement().textContent).toBe(JSON_SOURCE);
  });

  test("a detail card's code field is highlighted, as written", () => {
    interface Item {
      config: string;
    }

    const fields: Array<Field<Item>> = [
      { key: "config", title: "Config", fieldType: FieldType.YAML },
    ];

    render(
      <Detail<Item>
        item={{ config: "# the service's port\nport: 8080\n" }}
        fields={fields}
      />,
    );

    expect(codeElement()).toHaveClass("language-yaml");
    expect(codeElement().textContent).toBe(
      "# the service's port\nport: 8080\n",
    );
    expect(codeElement().querySelector(".hljs-comment")?.textContent).toBe(
      "# the service's port",
    );
  });

  test("loading it again gives the same highlighter, loaded once", async () => {
    const first: unknown = await loadCodeBlockHighlighter();
    const second: unknown = await loadCodeBlockHighlighter();

    expect(second).toBe(first);
    expect(registryLoads().count).toBe(1);
  });
});

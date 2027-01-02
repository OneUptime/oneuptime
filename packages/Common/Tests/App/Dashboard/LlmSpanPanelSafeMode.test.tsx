import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
/*
 * The Markdown viewer, as a stand-in that shows what it was handed: the test
 * suite's react-markdown mock renders raw text, so "safe mode" can only be
 * seen in the props the panel passes.
 */
jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  const mockReact: typeof React = jest.requireActual("react") as typeof React;

  return {
    __esModule: true,
    default: (props: { text: string; safeMode?: boolean }) => {
      return mockReact.createElement(
        "div",
        {
          "data-testid": "llm-markdown",
          "data-safe-mode": String(props.safeMode === true),
        },
        props.text,
      );
    },
  };
});

import LlmSpanPanel from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/LlmSpanPanel";

/*
 * What an LLM call recorded was written by whoever talks to the application,
 * and by the model: the span's panel draws it as the conversation's replay
 * does (LlmTranscriptStepView), its links not clickable and its images never
 * loaded. Whoever sends the span names the roles too, so no role is trusted.
 */
afterEach(() => {
  cleanup();
});

describe("LlmSpanPanel", () => {
  test("every recorded message is Markdown in safe mode, whatever its role", () => {
    render(
      <LlmSpanPanel
        attributes={{
          "gen_ai.system": "openai",
          "gen_ai.prompt.0.role": "system",
          "gen_ai.prompt.0.content": "You answer **briefly**.",
          "gen_ai.prompt.1.role": "user",
          "gen_ai.prompt.1.content": "![logo](https://example.com/logo.png)",
          "gen_ai.completion.0.role": "assistant",
          "gen_ai.completion.0.content": "[the docs](https://example.com/docs)",
        }}
      />,
    );

    expect(
      screen
        .getAllByTestId("llm-markdown")
        .map((message: HTMLElement): Array<string | null> => {
          return [message.textContent, message.getAttribute("data-safe-mode")];
        }),
    ).toEqual([
      ["You answer **briefly**.", "true"],
      ["![logo](https://example.com/logo.png)", "true"],
      ["[the docs](https://example.com/docs)", "true"],
    ]);
  });
});

import { describe, expect, test } from "@jest/globals";
import Markdown, { MarkdownContentType } from "../../../Server/Types/Markdown";

describe("Markdown server video rendering", () => {
  test("email renderer turns uploaded and direct videos into safe clickable links", async () => {
    const md: string = [
      "![Outage repro](https://oneuptime.example/file/image/access-token/abcdef12#video&width=480)",
      "",
      "![Walkthrough](https://cdn.example.com/walkthrough.mp4)",
    ].join("\n");

    const html: string = await Markdown.convertToHTML(
      md,
      MarkdownContentType.Email,
    );

    expect(html).not.toContain("<video");
    expect(html).not.toContain("<img");
    expect(html).toContain(
      'href="https://oneuptime.example/file/image/access-token/abcdef12"',
    );
    expect(html).toContain("&#9654; Outage repro");
    expect(html).toContain('href="https://cdn.example.com/walkthrough.mp4"');
    expect(html).toContain("&#9654; Walkthrough");
  });

  test("email renderer falls back to plain text when video URL uses an unsafe scheme", async () => {
    const html: string = await Markdown.convertToHTML(
      "![Bad clip](javascript:alert(1)#video)",
      MarkdownContentType.Email,
    );

    expect(html).not.toContain("<video");
    expect(html).not.toContain("javascript:");
    expect(html).toContain("Bad clip");
  });

  test("docs renderer emits a responsive HTML5 video element with clean src and optional width", async () => {
    const md: string =
      '![Setup demo](https://oneuptime.example/file/image/access-token/fedcba98#video&width=520 "Quick demo")';

    const html: string = await Markdown.convertToHTML(
      md,
      MarkdownContentType.Docs,
    );

    expect(html).toContain("<video ");
    expect(html).toContain(
      'src="https://oneuptime.example/file/image/access-token/fedcba98"',
    );
    expect(html).toContain("controls");
    expect(html).toContain("playsinline");
    expect(html).toContain('preload="metadata"');
    expect(html).toContain('class="docs-video"');
    expect(html).toContain('title="Quick demo"');
    expect(html).toContain('style="width:520px;max-width:100%;height:auto;"');
    expect(html).toContain('aria-label="Setup demo"');
  });

  test("docs renderer refuses javascript: and data: video URLs", async () => {
    const html: string = await Markdown.convertToHTML(
      "![Unsafe](data:video/mp4;base64,AAAA#video)",
      MarkdownContentType.Docs,
    );

    expect(html).not.toContain("<video");
    expect(html).not.toContain("data:video");
    expect(html).toContain("Unsafe");
  });

  test("blog renderer wraps videos in a styled figure with caption", async () => {
    const md: string =
      "![Release tour](https://cdn.example.com/tour.webm#width=600)";

    const html: string = await Markdown.convertToHTML(
      md,
      MarkdownContentType.Blog,
    );

    expect(html).toContain("<figure");
    expect(html).toContain("<video ");
    expect(html).toContain('src="https://cdn.example.com/tour.webm"');
    expect(html).toContain('style="width:600px;max-width:100%;height:auto;"');
    expect(html).toContain("<figcaption");
    expect(html).toContain("Release tour");
  });
});

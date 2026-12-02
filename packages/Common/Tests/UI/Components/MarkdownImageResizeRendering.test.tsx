import { afterEach, describe, expect, jest, test } from "@jest/globals";
import React, { ReactElement } from "react";
import "@testing-library/jest-dom";
import { cleanup, render } from "@testing-library/react";
import {
  htmlToMarkdown,
  markdownToHtml,
} from "../../../UI/Components/Markdown.tsx/MarkdownConverters";
import { pastedHtmlToMarkdown } from "../../../UI/Components/Markdown.tsx/MarkdownPaste";
import { markdownUrlTransform } from "../../../UI/Components/Markdown.tsx/MarkdownUrlTransform";
import MarkdownViewer from "../../../UI/Components/Markdown.tsx/MarkdownViewer";
import Markdown, { MarkdownContentType } from "../../../Server/Types/Markdown";
import EmailInlineImages from "../../../Server/Utils/Mail/EmailInlineImages";
import { MARKDOWN_IMAGE_WIDTH_ATTR } from "../../../Utils/Markdown/MarkdownImageSize";

interface MockReactMarkdownProps {
  children?: string | undefined;
  urlTransform?:
    | ((
        url: string,
        key: string,
        node: {
          type: string;
          tagName: string;
          properties: Record<string, unknown>;
          children: Array<unknown>;
        },
      ) => string | null | undefined)
    | undefined;
  components?: Record<string, React.ComponentType<any>> | undefined;
}

jest.mock("react-markdown", () => {
  const safeProtocol: RegExp = /^(?:https?|ircs?|mailto|xmpp):/i;
  const hasProtocol: RegExp = /^[^/?#]*:/;
  const imageMdPattern: RegExp = /^!\[([^\]]*)\]\(([^)\s]+)\)$/;

  return {
    __esModule: true,
    default: (props: MockReactMarkdownProps): ReactElement => {
      const text: string = (props.children || "").trim();
      const match: RegExpMatchArray | null = text.match(imageMdPattern);
      if (match && props.components?.["img"]) {
        const ImgComponent: React.ComponentType<any> = props.components["img"];
        const imgNode: {
          type: string;
          tagName: string;
          properties: Record<string, unknown>;
          children: Array<unknown>;
        } = {
          type: "element",
          tagName: "img",
          properties: {},
          children: [],
        };
        const transformedSrc: string | null | undefined = props.urlTransform
          ? props.urlTransform(match[2] || "", "src", imgNode)
          : match[2] || "";
        return React.createElement(
          "div",
          { "data-testid": "react-markdown" },
          React.createElement(ImgComponent, {
            alt: match[1] || "",
            src: transformedSrc ?? "",
            node: imgNode,
          }),
        );
      }
      return React.createElement(
        "div",
        { "data-testid": "react-markdown" },
        props.children,
      );
    },
    defaultUrlTransform: (url: string): string => {
      if (url.indexOf(":") === -1 || safeProtocol.test(url)) {
        return url;
      }
      return hasProtocol.test(url) ? "" : url;
    },
  };
});

const PNG_1X1_DATA_URI: string =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

afterEach(() => {
  cleanup();
});

describe("Markdown resized images across converters, paste, viewer, and server", () => {
  describe("MarkdownConverters", () => {
    test("renders #width=<px> into data-markdown-width and inline width while keeping clean src", () => {
      const html: string = markdownToHtml(
        "![Architecture](https://app.example/file/image/access-token/abc123#width=420)",
      );

      expect(html).toBe(
        `<p><img alt="Architecture" src="https://app.example/file/image/access-token/abc123" ${MARKDOWN_IMAGE_WIDTH_ATTR}="420" style="width: 420px;"></p>`,
      );
    });

    test("round-trips resized images with titles, query strings, and existing fragments", () => {
      const cases: Array<string> = [
        "![shot.png](https://app.example/file/image/access-token/abc123#width=360)",
        '![shot.png](https://cdn.example/img.png?sig=1&v=2#width=280 "Caption")',
        "![sprite.svg](https://cdn.example/sprite.svg#icon-a&width=180)",
        `![inline.png](${PNG_1X1_DATA_URI}#width=240)`,
      ];

      for (const md of cases) {
        expect(htmlToMarkdown(markdownToHtml(md))).toBe(md);
      }
    });

    test("ignores invalid width attributes when serializing back to markdown", () => {
      expect(
        htmlToMarkdown(
          `<p><img alt="a" src="https://x.test/a.png" ${MARKDOWN_IMAGE_WIDTH_ATTR}="bogus"></p>`,
        ),
      ).toBe("![a](https://x.test/a.png)");
      expect(
        htmlToMarkdown(
          `<p><img alt="a" src="https://x.test/a.png" ${MARKDOWN_IMAGE_WIDTH_ATTR}="5"></p>`,
        ),
      ).toBe("![a](https://x.test/a.png)");
    });
  });

  describe("MarkdownPaste", () => {
    test("preserves valid data-markdown-width when pasting rendered images and drops invalid values", () => {
      expect(
        pastedHtmlToMarkdown(
          `<p><img alt="Diagram" src="https://app.example/file/image/access-token/abc123" ${MARKDOWN_IMAGE_WIDTH_ATTR}="340" style="width: 340px;"></p>`,
        ),
      ).toBe(
        "![Diagram](https://app.example/file/image/access-token/abc123#width=340)",
      );

      expect(
        pastedHtmlToMarkdown(
          `<p><img alt="Diagram" src="https://app.example/file/image/access-token/abc123" ${MARKDOWN_IMAGE_WIDTH_ATTR}="999999"></p>`,
        ),
      ).toBe("![Diagram](https://app.example/file/image/access-token/abc123)");
    });
  });

  describe("MarkdownUrlTransform", () => {
    const imgNode: Parameters<typeof markdownUrlTransform>[2] = {
      type: "element",
      tagName: "img",
      properties: {},
      children: [],
    };

    test("keeps resized inline raster data URIs and rejects unsafe schemes with #width", () => {
      expect(
        markdownUrlTransform(`${PNG_1X1_DATA_URI}#width=300`, "src", imgNode),
      ).toBe(`${PNG_1X1_DATA_URI}#width=300`);

      expect(
        markdownUrlTransform(
          "data:text/html;base64,PHNjcmlwdD48L3NjcmlwdD4=#width=300",
          "src",
          imgNode,
        ),
      ).toBe("");

      expect(
        markdownUrlTransform("javascript:alert(1)#width=300", "src", imgNode),
      ).toBe("");
    });
  });

  describe("MarkdownViewer", () => {
    test("renders resized image with clean src, explicit width style, responsive max-w-full, and data-markdown-width", () => {
      const { container } = render(
        <MarkdownViewer text="![Graph](https://app.example/file/image/access-token/abc123#width=360)" />,
      );

      const img: HTMLImageElement = container.querySelector(
        "img",
      ) as HTMLImageElement;
      expect(img).not.toBeNull();
      // Clean src (no #width=360) so SessionAwareImage ?sessionRetry= keeps working.
      expect(img.getAttribute("src")).toBe(
        "https://app.example/file/image/access-token/abc123",
      );
      expect(img.style.width).toBe("360px");
      expect(img.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe("360");
      expect(img.className).toContain("max-w-full");
      expect(img.className).toContain("h-auto");
    });

    test("renders resized inline base64 screenshot cleanly", () => {
      const { container } = render(
        <MarkdownViewer
          text={`![Screenshot](${PNG_1X1_DATA_URI}#width=280)`}
        />,
      );

      const img: HTMLImageElement = container.querySelector(
        "img",
      ) as HTMLImageElement;
      expect(img).not.toBeNull();
      expect(img.getAttribute("src")).toBe(PNG_1X1_DATA_URI);
      expect(img.style.width).toBe("280px");
      expect(img.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe("280");
    });

    test("leaves unresized images without inline width or data-markdown-width", () => {
      const { container } = render(
        <MarkdownViewer text="![Graph](https://app.example/file/image/access-token/abc123)" />,
      );

      const img: HTMLImageElement = container.querySelector(
        "img",
      ) as HTMLImageElement;
      expect(img).not.toBeNull();
      expect(img.style.width).toBe("");
      expect(img.hasAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe(false);
    });

    test("still suppresses resized images in safeMode", () => {
      const { container } = render(
        <MarkdownViewer
          safeMode={true}
          text="![Secret](https://attacker.example/pixel.png#width=300)"
        />,
      );

      expect(container.querySelector("img")).toBeNull();
      expect(container.textContent).toContain("[image: Secret]");
    });
  });

  describe("Server Markdown renderers", () => {
    test("email renderer emits responsive inline width and keeps src clean", async () => {
      const html: string = await Markdown.convertToHTML(
        "![Chart](https://app.example/file/image/access-token/abc123#width=320)",
        MarkdownContentType.Email,
      );

      expect(html).toContain(
        'src="https://app.example/file/image/access-token/abc123"',
      );
      expect(html).toContain('style="width:320px;max-width:100%;height:auto;"');
      expect(html).not.toContain("#width=320");
    });

    test("email renderer attaches resized inline base64 screenshots as CID while preserving width", async () => {
      const html: string = await Markdown.convertToHTML(
        `![Monitor](${PNG_1X1_DATA_URI}#width=280)`,
        MarkdownContentType.Email,
      );

      expect(html).toContain(`src="${PNG_1X1_DATA_URI}"`);
      expect(html).toContain('style="width:280px;max-width:100%;height:auto;"');

      const attached: ReturnType<typeof EmailInlineImages.attach> =
        EmailInlineImages.attach(html);
      expect(attached.inlineImages).toHaveLength(1);
      expect(attached.html).toContain('src="cid:');
      expect(attached.html).toContain(
        'style="width:280px;max-width:100%;height:auto;"',
      );
    });

    test("docs and blog renderers apply responsive width style and strip #width from src", async () => {
      const docsHtml: string = await Markdown.convertToHTML(
        "![Diagram](https://cdn.example/diagram.png#width=480)",
        MarkdownContentType.Docs,
      );
      expect(docsHtml).toContain('src="https://cdn.example/diagram.png"');
      expect(docsHtml).toContain(
        'style="width:480px;max-width:100%;height:auto;"',
      );

      const blogHtml: string = await Markdown.convertToHTML(
        "![Diagram](https://cdn.example/diagram.png#width=480)",
        MarkdownContentType.Blog,
      );
      expect(blogHtml).toContain('src="https://cdn.example/diagram.png"');
      expect(blogHtml).toContain(
        'style="width:480px;max-width:100%;height:auto;"',
      );
    });

    test("plain-text conversion never leaks #width fragment", () => {
      const plain: string = Markdown.convertToPlainText(
        "Root cause:\n\n![Latency chart](https://app.example/file/image/access-token/abc123#width=420)",
      );

      expect(plain).not.toContain("#width");
      expect(plain).not.toContain("420");
    });
  });
});

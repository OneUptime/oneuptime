import { describe, expect, test } from "@jest/globals";
import {
  MAX_MARKDOWN_IMAGE_WIDTH_PX,
  MIN_MARKDOWN_IMAGE_WIDTH_PX,
  clampMarkdownImageWidth,
  parseMarkdownImageSize,
  parseMarkdownImageWidth,
  withMarkdownImageSize,
} from "../../../Utils/Markdown/MarkdownImageSize";
import {
  readImageTokens,
  readMarkdownImageReferences,
} from "../../../Types/File/MarkdownFiles";

describe("MarkdownImageSize", () => {
  describe("parseMarkdownImageWidth", () => {
    test("accepts valid integer widths within bounds", () => {
      expect(parseMarkdownImageWidth(MIN_MARKDOWN_IMAGE_WIDTH_PX)).toBe(
        MIN_MARKDOWN_IMAGE_WIDTH_PX,
      );
      expect(parseMarkdownImageWidth(420)).toBe(420);
      expect(parseMarkdownImageWidth("360")).toBe(360);
      expect(parseMarkdownImageWidth(" 512 ")).toBe(512);
      expect(parseMarkdownImageWidth(MAX_MARKDOWN_IMAGE_WIDTH_PX)).toBe(
        MAX_MARKDOWN_IMAGE_WIDTH_PX,
      );
    });

    test("rejects non-numeric, decimal, empty, or out-of-range values", () => {
      expect(parseMarkdownImageWidth(null)).toBeNull();
      expect(parseMarkdownImageWidth(undefined)).toBeNull();
      expect(parseMarkdownImageWidth("")).toBeNull();
      expect(parseMarkdownImageWidth("400px")).toBeNull();
      expect(parseMarkdownImageWidth("abc")).toBeNull();
      expect(parseMarkdownImageWidth(400.5)).toBeNull();
      expect(parseMarkdownImageWidth("400.5")).toBeNull();
      expect(parseMarkdownImageWidth(NaN)).toBeNull();
      expect(parseMarkdownImageWidth(Infinity)).toBeNull();
      expect(parseMarkdownImageWidth(0)).toBeNull();
      expect(parseMarkdownImageWidth(-100)).toBeNull();
      expect(
        parseMarkdownImageWidth(MIN_MARKDOWN_IMAGE_WIDTH_PX - 1),
      ).toBeNull();
      expect(
        parseMarkdownImageWidth(MAX_MARKDOWN_IMAGE_WIDTH_PX + 1),
      ).toBeNull();
      expect(parseMarkdownImageWidth("999999")).toBeNull();
    });
  });

  describe("clampMarkdownImageWidth", () => {
    test("rounds and clamps to default and custom bounds", () => {
      expect(clampMarkdownImageWidth(319.6)).toBe(320);
      expect(clampMarkdownImageWidth(10)).toBe(MIN_MARKDOWN_IMAGE_WIDTH_PX);
      expect(clampMarkdownImageWidth(10000)).toBe(MAX_MARKDOWN_IMAGE_WIDTH_PX);
      expect(clampMarkdownImageWidth(30, { min: 48, max: 600 })).toBe(48);
      expect(clampMarkdownImageWidth(900, { min: 48, max: 600 })).toBe(600);
      expect(clampMarkdownImageWidth(Number.NaN, { min: 48, max: 600 })).toBe(
        48,
      );
    });
  });

  describe("parseMarkdownImageSize", () => {
    test("leaves plain URLs without a fragment untouched", () => {
      const url: string =
        "https://app.example/file/image/access-token/deadbeef1234";
      expect(parseMarkdownImageSize(url)).toEqual({ url: url, width: null });
    });

    test("parses #width=<px> and strips it from the returned URL", () => {
      expect(
        parseMarkdownImageSize(
          "https://app.example/file/image/access-token/deadbeef1234#width=420",
        ),
      ).toEqual({
        url: "https://app.example/file/image/access-token/deadbeef1234",
        width: 420,
      });
    });

    test("preserves query strings and signed URL parameters", () => {
      expect(
        parseMarkdownImageSize(
          "https://cdn.example.com/chart.png?sig=abc123&expires=9999#width=300",
        ),
      ).toEqual({
        url: "https://cdn.example.com/chart.png?sig=abc123&expires=9999",
        width: 300,
      });
    });

    test("works on inline base64 data URIs", () => {
      const dataUri: string = "data:image/png;base64,iVBORw0KGgo=";
      expect(parseMarkdownImageSize(`${dataUri}#width=280`)).toEqual({
        url: dataUri,
        width: 280,
      });
    });

    test("preserves unrelated fragments alone and alongside width", () => {
      expect(
        parseMarkdownImageSize("https://example.com/sprite.svg#icon-arrow"),
      ).toEqual({
        url: "https://example.com/sprite.svg#icon-arrow",
        width: null,
      });

      expect(
        parseMarkdownImageSize(
          "https://example.com/sprite.svg#icon-arrow&width=240",
        ),
      ).toEqual({
        url: "https://example.com/sprite.svg#icon-arrow",
        width: 240,
      });

      expect(
        parseMarkdownImageSize(
          "https://example.com/sprite.svg#width=240&view=compact",
        ),
      ).toEqual({
        url: "https://example.com/sprite.svg#view=compact",
        width: 240,
      });
    });

    test("ignores invalid width fragments and returns the original URL", () => {
      for (const bad of [
        "https://example.com/a.png#width=0",
        "https://example.com/a.png#width=abc",
        "https://example.com/a.png#width=400px",
        "https://example.com/a.png#width=99999",
        "https://example.com/a.png#",
      ]) {
        expect(parseMarkdownImageSize(bad)).toEqual({ url: bad, width: null });
      }
    });

    test("handles multiple width params by taking the last valid one", () => {
      expect(
        parseMarkdownImageSize(
          "https://example.com/a.png#width=200&keep=1&width=350",
        ),
      ).toEqual({
        url: "https://example.com/a.png#keep=1",
        width: 350,
      });
    });

    test("handles empty or nullish inputs safely", () => {
      expect(parseMarkdownImageSize("")).toEqual({ url: "", width: null });
      expect(parseMarkdownImageSize(null)).toEqual({ url: "", width: null });
      expect(parseMarkdownImageSize(undefined)).toEqual({
        url: "",
        width: null,
      });
    });
  });

  describe("withMarkdownImageSize", () => {
    test("appends, updates, and removes #width=<px> cleanly", () => {
      const base: string =
        "https://app.example/file/image/access-token/a1b2c3d4";

      const sized: string = withMarkdownImageSize(base, 400);
      expect(sized).toBe(`${base}#width=400`);

      const resized: string = withMarkdownImageSize(sized, 280);
      expect(resized).toBe(`${base}#width=280`);

      const reset: string = withMarkdownImageSize(resized, null);
      expect(reset).toBe(base);
    });

    test("preserves existing unrelated fragments when adding and removing width", () => {
      const base: string = "https://example.com/sprite.svg#icon";
      const sized: string = withMarkdownImageSize(base, 180);
      expect(sized).toBe("https://example.com/sprite.svg#icon&width=180");

      const updated: string = withMarkdownImageSize(sized, 220);
      expect(updated).toBe("https://example.com/sprite.svg#icon&width=220");

      const reset: string = withMarkdownImageSize(updated, null);
      expect(reset).toBe(base);
    });

    test("handles trailing bare hash and rounds/clamps width", () => {
      expect(withMarkdownImageSize("https://example.com/a.png#", 300.7)).toBe(
        "https://example.com/a.png#width=301",
      );
      expect(withMarkdownImageSize("https://example.com/a.png", 5)).toBe(
        `https://example.com/a.png#width=${MIN_MARKDOWN_IMAGE_WIDTH_PX}`,
      );
      expect(withMarkdownImageSize("", 300)).toBe("");
    });
  });

  describe("compatibility with MarkdownFiles access-token extraction", () => {
    test("extracts the exact file access token and clean URL from resized inline images", () => {
      const md: string =
        "See screenshot:\n\n![latency.png](https://oneuptime.example/file/image/access-token/abcdef0123456789#width=420)";

      expect(readImageTokens(md)).toEqual(["abcdef0123456789"]);
      expect(readMarkdownImageReferences(md)).toEqual([
        {
          token: "abcdef0123456789",
          url: "https://oneuptime.example/file/image/access-token/abcdef0123456789",
        },
      ]);
    });
  });
});

jest.mock("Common/Server/Types/Markdown", () => {
  return {
    __esModule: true,
    MarkdownContentType: {
      Blog: "Blog",
    },
    default: {
      convertToHTML: jest.fn(),
    },
  };
});

jest.mock("Common/Server/DatabaseConfig", () => {
  return {
    __esModule: true,
    default: {},
  };
});

jest.mock("Common/Server/Utils/CodeRepository/CodeRepository", () => {
  return {
    __esModule: true,
    default: {},
  };
});

import BlogPostUtil from "../Utils/BlogPost";
import LocalFile from "Common/Server/Utils/LocalFile";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

describe("BlogPostUtil.getValidationSummaryHtml path traversal guard", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("rejects traversal slugs without reading outside the blog posts directory", async () => {
    const doesFileExistSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      LocalFile,
      "doesFileExist",
    );
    const readSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      LocalFile,
      "read",
    );

    for (const badSlug of [
      "../../etc/passwd",
      "../secret",
      "2026-01-01/../../etc/hosts",
      "foo\\bar",
      "slug with spaces",
      "",
    ]) {
      const result: string | null =
        await BlogPostUtil.getValidationSummaryHtml(badSlug);
      expect(result).toBeNull();
    }

    expect(doesFileExistSpy).not.toHaveBeenCalled();
    expect(readSpy).not.toHaveBeenCalled();
  });
});

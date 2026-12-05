import {
  DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
  DOCS_STATIC_PICTURE_CACHE_CONTROL,
  docsStaticUrl,
  getDocsStaticCacheControl,
} from "../../../FeatureSet/Docs/Utils/DocsStaticAssets";
import { afterAll, beforeAll, describe, expect, it } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * The addresses the docs link their own files by, and how long a request
 * for one is kept (Docs/Utils/DocsStaticAssets.ts, #12398), on files this
 * suite writes. DocsStaticFilesCache.test.ts runs the real docs.
 */

let root: string;

const write: (file: string, content: string) => string = (
  file: string,
  content: string,
): string => {
  const filePath: string = path.join(root, file);
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content);
  return filePath;
};

const versionOf: (content: string) => string = (content: string): string => {
  return crypto.createHash("sha256").update(content).digest("hex").slice(0, 12);
};

beforeAll(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), "docs-static-assets-"));
  write("css/style.css", ".a{color:red}");
  write("fonts/Inter.woff2", "font bytes");
  write("images/logo.svg", "<svg/>");
  write("images/screens/en/shot.webp", "picture");
  write("js/docs.js", "var page = 1;");
  write("scripts/install.sh", "echo install");
});

afterAll(() => {
  fs.rmSync(root, { recursive: true, force: true });
});

describe("the address a page links a file by", () => {
  it("names a stylesheet's, a font's, a picture's and a page script's content", () => {
    expect(docsStaticUrl("/css/style.css", root)).toBe(
      `/docs/static/css/style.css?v=${versionOf(".a{color:red}")}`,
    );
    expect(docsStaticUrl("/fonts/Inter.woff2", root)).toBe(
      `/docs/static/fonts/Inter.woff2?v=${versionOf("font bytes")}`,
    );
    expect(docsStaticUrl("/images/logo.svg", root)).toBe(
      `/docs/static/images/logo.svg?v=${versionOf("<svg/>")}`,
    );
    // The page's scripts, which left the page (#12600).
    expect(docsStaticUrl("/js/docs.js", root)).toBe(
      `/docs/static/js/docs.js?v=${versionOf("var page = 1;")}`,
    );
  });

  it("is a new address when the file's content changes", () => {
    const filePath: string = write("css/changing.css", "first");
    const before: string = docsStaticUrl("/css/changing.css", root);

    fs.writeFileSync(filePath, "second, longer");

    expect(before).toBe(
      `/docs/static/css/changing.css?v=${versionOf("first")}`,
    );
    expect(docsStaticUrl("/css/changing.css", root)).toBe(
      `/docs/static/css/changing.css?v=${versionOf("second, longer")}`,
    );
  });

  it("is the plain address for an installer, which is never versioned", () => {
    expect(docsStaticUrl("/scripts/install.sh", root)).toBe(
      "/docs/static/scripts/install.sh",
    );
  });

  it("is the plain address for a file it cannot read, rather than fail the page", () => {
    expect(docsStaticUrl("/css/missing.css", root)).toBe(
      "/docs/static/css/missing.css",
    );
    expect(docsStaticUrl("/css", root)).toBe("/docs/static/css");
  });

  it("reads nothing outside the docs' files", () => {
    const outside: string = path.join(path.dirname(root), "outside.css");
    fs.writeFileSync(outside, "not the docs'");

    try {
      expect(docsStaticUrl("/../outside.css", root)).not.toContain("?v=");
    } finally {
      fs.rmSync(outside, { force: true });
    }
  });
});

describe("how long a request for a file is kept", () => {
  const cacheControlOf: (file: string, version: unknown) => string | null = (
    file: string,
    version: unknown,
  ): string | null => {
    return getDocsStaticCacheControl({
      filePath: path.join(root, file),
      version: version,
      staticRoot: root,
    });
  };

  it("a year, immutable, when it names the file's content", () => {
    expect(cacheControlOf("css/style.css", versionOf(".a{color:red}"))).toBe(
      DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
    );
    expect(cacheControlOf("fonts/Inter.woff2", versionOf("font bytes"))).toBe(
      DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
    );
    expect(
      cacheControlOf("images/screens/en/shot.webp", versionOf("picture")),
    ).toBe(DOCS_STATIC_IMMUTABLE_CACHE_CONTROL);
    expect(cacheControlOf("js/docs.js", versionOf("var page = 1;"))).toBe(
      DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
    );
  });

  it("as serve-static says, for a stylesheet or a font at another address", () => {
    for (const version of [
      undefined,
      "",
      "000000000000",
      versionOf(".a{color:red}").toUpperCase(),
      [versionOf(".a{color:red}")],
      { v: versionOf(".a{color:red}") },
    ]) {
      expect(cacheControlOf("css/style.css", version)).toBeNull();
    }

    expect(cacheControlOf("fonts/Inter.woff2", undefined)).toBeNull();
    expect(cacheControlOf("js/docs.js", undefined)).toBeNull();
    expect(cacheControlOf("js/docs.js", "000000000000")).toBeNull();
  });

  it("a day, for a picture at its plain address or another build's", () => {
    expect(cacheControlOf("images/logo.svg", undefined)).toBe(
      DOCS_STATIC_PICTURE_CACHE_CONTROL,
    );
    expect(cacheControlOf("images/screens/en/shot.webp", "000000000000")).toBe(
      DOCS_STATIC_PICTURE_CACHE_CONTROL,
    );
  });

  it("as serve-static says, for an installer, even with its content's version", () => {
    expect(
      cacheControlOf("scripts/install.sh", versionOf("echo install")),
    ).toBeNull();
    expect(cacheControlOf("scripts/install.sh", undefined)).toBeNull();
  });

  it("as serve-static says, for a file outside the docs' files", () => {
    expect(
      getDocsStaticCacheControl({
        filePath: path.join(path.dirname(root), "elsewhere", "style.css"),
        version: versionOf(".a{color:red}"),
        staticRoot: root,
      }),
    ).toBeNull();
  });
});

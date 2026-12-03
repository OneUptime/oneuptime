import {
  decodeCharacterReferences,
  getStatusPageCustomCodeClasses,
  MAX_KEPT_CLASS_CHARACTERS,
  MAX_KEPT_CLASSES,
} from "../../../../Server/Utils/StatusPage/StatusPageCustomCodeClasses";
import { describe, expect, it } from "@jest/globals";

/*
 * THE CLASSES A STATUS PAGE'S OWN CODE WRITES (#12502).
 *
 * Where the status page app's stylesheet holds every class a page's header
 * and footer HTML write, and the page has no JavaScript, the page links the
 * stylesheet alone, not Tailwind's runtime (App/FeatureSet/Frontend/Utils/
 * StatusPage.ts). A class read wrongly could leave the page's own HTML
 * unstyled, so these are read as a browser reads them, and anything that
 * could add a class while the page runs makes them unknown (null): the
 * runtime then styles the page, as it did before.
 */

const classesOf: (
  headerHTML: string,
  footerHTML?: string,
) => Array<string> | null = (
  headerHTML: string,
  footerHTML?: string,
): Array<string> | null => {
  return getStatusPageCustomCodeClasses({
    headerHTML: headerHTML,
    footerHTML: footerHTML,
  });
};

describe("the classes a status page's own HTML writes (#12502)", () => {
  it("are every class attribute's classes, sorted, each once", () => {
    expect(
      classesOf(
        '<nav class="flex items-center"><a class="text-sm flex" href="/">Acme</a></nav>',
        '<footer class="py-8 text-sm">Acme Inc.</footer>',
      ),
    ).toEqual(["flex", "items-center", "py-8", "text-sm"]);
  });

  it("are read whole, variants, arbitrary values and modifiers with them", () => {
    expect(
      classesOf(
        '<div class="md:flex dark:bg-gray-900 hover:underline w-[13px] grid-cols-[1fr_auto] !mt-0 -mx-2 group-hover/item:block 2xl:p-4 w-1/2 w-0.5"></div>',
      ),
    ).toEqual(
      [
        "md:flex",
        "dark:bg-gray-900",
        "hover:underline",
        "w-[13px]",
        "grid-cols-[1fr_auto]",
        "!mt-0",
        "-mx-2",
        "group-hover/item:block",
        "2xl:p-4",
        "w-1/2",
        "w-0.5",
      ].sort(),
    );
  });

  it("are read with their character references decoded, as a browser decodes them", () => {
    expect(
      classesOf(
        '<div class="[&amp;&gt;*]:p-4 before:content-[&quot;x&quot;] &#x77;-4 &#119;-2 after:content-[&apos;y&apos;]"></div>',
      ),
    ).toEqual(
      [
        "[&>*]:p-4",
        'before:content-["x"]',
        "w-4",
        "w-2",
        "after:content-['y']",
      ].sort(),
    );
  });

  it("keep a reference without its semicolon, or one not known here, as written: it matches no class of OneUptime's", () => {
    expect(classesOf('<div class="a&ampb &unknown;x"></div>')).toEqual([
      "&unknown;x",
      "a&ampb",
    ]);
  });

  it("are read however the attribute is written", () => {
    expect(
      classesOf(
        [
          "<div class='single'></div>",
          "<div class=unquoted></div>",
          '<div CLASS="upper"></div>',
          '<div\nclass = "spaced"></div>',
          '<div id="x"class="after-quote"></div>',
          '<div/class="after-slash"></div>',
          '<svg class="h-5 w-5"><path class="fill-current"/></svg>',
        ].join(""),
      ),
    ).toEqual(
      [
        "single",
        "unquoted",
        "upper",
        "spaced",
        "after-quote",
        "after-slash",
        "h-5",
        "w-5",
        "fill-current",
      ].sort(),
    );
  });

  it("are split at ASCII whitespace only, as DOMTokenList splits them", () => {
    expect(classesOf('<div class=" a\tb\nc\fd\re f "></div>')).toEqual([
      "a",
      "b",
      "c",
      "d",
      "e f",
    ]);
  });

  it("are not read from an attribute whose name only ends in class", () => {
    expect(
      classesOf(
        '<div data-class="no-1" xclass="no-2" aria-class="no-3" class="yes"></div>',
      ),
    ).toEqual(["yes"]);
  });

  it("are read from comments, templates and styles too, which can only keep the runtime", () => {
    expect(
      classesOf(
        '<!-- <div class="commented"></div> --><template><p class="templated"></p></template><p class="shown"></p>',
      ),
    ).toEqual(["commented", "shown", "templated"]);
  });

  it("are none for a page with no code, or HTML that writes no class", () => {
    expect(getStatusPageCustomCodeClasses({})).toEqual([]);
    expect(
      getStatusPageCustomCodeClasses({
        headerHTML: "",
        footerHTML: "",
        customJavaScript: "",
      }),
    ).toEqual([]);
    expect(
      getStatusPageCustomCodeClasses({
        headerHTML: null,
        footerHTML: null,
        customJavaScript: null,
      }),
    ).toEqual([]);
    expect(classesOf("<p>Plain text, <b>bold</b>.</p>")).toEqual([]);
    expect(classesOf('<p class="">Empty</p><p class>Bare</p>')).toEqual([]);
  });

  it.each([
    ["a script", '<script>document.body.classList.add("x")</script>'],
    [
      "a script, written in capitals",
      '<SCRIPT src="https://cdn.tailwindcss.com"></SCRIPT>',
    ],
    ["an event handler", '<img src="logo.png" onerror="this.className=\'x\'">'],
    [
      "an event handler, spaced out",
      '<div class="flex" onClick = "go()"></div>',
    ],
    [
      "a javascript: address",
      '<a class="flex" href="javascript:void(0)">Go</a>',
    ],
    [
      "a javascript: address with a tab in it",
      '<a href="java\tscript:go()">Go</a>',
    ],
    [
      "a javascript: address with a referenced tab in it",
      '<a href="java&#x09;script:go()">Go</a>',
    ],
    [
      "a javascript: address, its letters referenced",
      '<a href="&#106;avascript:go()">Go</a>',
    ],
    [
      "SVG that sets an attribute",
      '<svg><set attributeName="class" to="hidden"/></svg>',
    ],
    [
      "a style only the runtime compiles",
      '<style type="text/tailwindcss">.btn { @apply px-4; }</style>',
    ],
    [
      "a style only the runtime compiles, unquoted",
      "<style type=text/tailwindcss>.btn{}</style>",
    ],
  ])("are not known where its HTML has %s", (_name: string, html: string) => {
    expect(classesOf(html)).toBeNull();
    // In the footer as well as the header.
    expect(classesOf('<p class="flex"></p>', html)).toBeNull();
  });

  it("are not known where the page has JavaScript of its own, which may add any class while it runs", () => {
    expect(
      getStatusPageCustomCodeClasses({
        headerHTML: '<p class="flex"></p>',
        customJavaScript: "window.acmeWidget = true;",
      }),
    ).toBeNull();
    expect(
      getStatusPageCustomCodeClasses({
        customJavaScript: "window.acmeWidget = true;",
      }),
    ).toBeNull();

    // JavaScript that is only whitespace runs nothing.
    expect(
      getStatusPageCustomCodeClasses({
        headerHTML: '<p class="flex"></p>',
        customJavaScript: " \n\t",
      }),
    ).toEqual(["flex"]);
  });

  it("are not known past the most that are kept", () => {
    const classes: (count: number, prefix: string) => string = (
      count: number,
      prefix: string,
    ): string => {
      return Array.from({ length: count }, (_value: unknown, index: number) => {
        return `${prefix}${index}`;
      }).join(" ");
    };

    expect(
      classesOf(`<div class="${classes(MAX_KEPT_CLASSES, "c-")}"></div>`),
    ).toHaveLength(MAX_KEPT_CLASSES);
    expect(
      classesOf(`<div class="${classes(MAX_KEPT_CLASSES + 1, "c-")}"></div>`),
    ).toBeNull();

    // Counted across the header and the footer, each class once.
    expect(
      classesOf(
        `<div class="${classes(MAX_KEPT_CLASSES, "c-")}"></div>`,
        `<div class="${classes(MAX_KEPT_CLASSES, "c-")}"></div>`,
      ),
    ).toHaveLength(MAX_KEPT_CLASSES);
    expect(
      classesOf(
        `<div class="${classes(MAX_KEPT_CLASSES, "c-")}"></div>`,
        '<div class="one-more"></div>',
      ),
    ).toBeNull();

    // And by their characters.
    const long: string = "x".repeat(MAX_KEPT_CLASS_CHARACTERS / 2);

    expect(classesOf(`<div class="${long}a ${long}b"></div>`)).toBeNull();
    expect(classesOf(`<div class="${long}"></div>`)).toEqual([long]);
  });
});

describe("a character reference, decoded", () => {
  it("is its character, by number in either base or by its name", () => {
    expect(
      decodeCharacterReferences(
        "&#38;&#x26;&#X26;&amp;&lt;&gt;&quot;&apos;&nbsp;",
      ),
    ).toBe("&&&&<>\"' ");
    expect(decodeCharacterReferences("&#x1F600;")).toBe("\u{1F600}");
  });

  it("is the replacement character for a number no character has", () => {
    expect(decodeCharacterReferences("&#0;&#xD800;&#x110000;")).toBe("���");
  });

  it("is left as written without its semicolon, or with a name not known here", () => {
    expect(decodeCharacterReferences("&amp &copy; &#38")).toBe(
      "&amp &copy; &#38",
    );
  });
});

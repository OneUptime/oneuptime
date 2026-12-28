"use strict";

/**
 * What the README and its 16 translations say, held to what makes it true.
 *
 * The README is short on purpose: what OneUptime is, how to try it on
 * OneUptime Cloud, how to install it, where to get help, how to contribute,
 * and the license, with the docs linked for everything else. So the little it
 * says has to stay true, and every translation has to keep saying it:
 *
 *  - each translation keeps the English layout line for line: the same
 *    headings, list items, HTML, code blocks, images and links, and each
 *    docs link opens the same page in the translation's own language. App's
 *    ReadmeDocsLinks holds those pages to the docs' nav;
 *  - every link is a full https URL, a mailto: address or a path from the
 *    repository root, so it lands in the same place from Docs/translations/,
 *    and every path names a file or directory that is there;
 *  - the top reads well in both of GitHub's themes and at any width: the
 *    logo and the product screenshot have dark-mode versions, and the
 *    language switcher never splits a name or starts a line with its dot;
 *  - each README says what OneUptime is in the docs' own Getting Started
 *    paragraph, in its language, and the chart's README in the same words;
 *  - the sentences beside the Docker Compose commands say what the commands
 *    do: the line npm start ends with, the address it serves, the first
 *    account, HOST, and the memory the Docker Compose guide asks for. What
 *    to set comes BEFORE the commands that need it, HOST before the Docker
 *    Compose block and host before the Helm one;
 *  - the Helm commands add the repository the chart's own README adds, and
 *    install the chart this repository builds, under the release name that
 *    README upgrades and uninstalls, with a value the chart has;
 *  - the sign-up, Slack, support and sales addresses are the ones the
 *    product, the website and the docs give;
 *  - the License section names the editions as the editions list does;
 *  - in Persian, an English phrase that ends in punctuation (OneUptime is
 *    up!, ee/) keeps it on its own side of a right-to-left line;
 *  - and no README carries an emoji.
 *
 * ReadmeQuickStart pins the Docker Compose block itself, and
 * RepositoryLicensing the license and edition wording.
 */

const fs = require("fs");
const path = require("path");
const zlib = require("zlib");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TRANSLATIONS_DIR = "Docs/translations";
const DOCS_CONTENT = "packages/App/FeatureSet/Docs/Content";
const WEBSITE_ORIGIN = "https://oneuptime.com";
const DOCS_PATH = "/docs/";
const COMPOSE_GUIDE = "installation/docker-compose.md";
const CHART_DIR = "HelmChart/Public/oneuptime";
const CHART_README = `${CHART_DIR}/README.md`;
const README_TRANSLATION = /^README\.([\w-]+)\.md$/;
const HEADING = /^(#{1,6}) /;
const HTML_LINK = /\b(?:href|src|srcset)="([^"]*)"/g;
const MARKDOWN_LINK = /\]\(([^()\s]*)\)/g;
const IMAGE_SOURCE = /\b(?:src|srcset)="([^"]*)"/g;
const ALT_TEXT = /\balt="[^"]*"/g;
const ALLOWED_LINK = /^(?:https:\/\/|mailto:|\/)/;
const SLACK_INVITE =
  /https:\/\/join\.slack\.com\/t\/[\w-]+\/shared_invite\/[\w-]+/g;
const EMOJI = /\p{Extended_Pictographic}/u;
const WHITESPACE = /\s+/;
const RIGHT_TO_LEFT_MARK = "\u{200F}";
const LEFT_TO_RIGHT_MARK = "\u{200E}";
const GETTING_STARTED = "introduction/getting-started.md";
const FENCE = "```";
const STEP_THREE = /[3\u{06F3}]/u;
/*
 * The README's code blocks, in order: the one-line installer, offered first,
 * the Docker Compose quick start, and the two Helm commands. Each block is
 * two fences, so block n opens at fence 2n.
 */
const INSTALLER_BLOCK = 0;
const QUICK_START_BLOCK = 1;
const HELM_BLOCK = 2;
const INSTALLER = "curl -fsSL https://oneuptime.com/install.sh | bash";
const HOST_STEP = "# 3. Set HOST to the address people will use";

// The logo pair the docs' header shows, light and dark.
const LIGHT_LOGO = "packages/App/FeatureSet/Docs/Static/images/logo-light.svg";
const DARK_LOGO = "packages/App/FeatureSet/Docs/Static/images/logo-dark.svg";
const LOGO_LINE = `  <a href="https://oneuptime.com"><picture><source media="(prefers-color-scheme: dark)" srcset="/${DARK_LOGO}"><img alt="OneUptime" width="42%" src="/${LIGHT_LOGO}"></picture></a>`;
const SVG_FILL = /fill="#([0-9a-fA-F]{6})"/g;

/*
 * The product under the intro: the home page's hero window
 * (rust/crates/ou-home/templates/Partials/home-mocks/mock-hero.html.j2) on the home page's
 * stage, once on GitHub's white page and once on its dark one, so neither
 * theme shows it as a box of the other's colour. Its alt text is translated.
 */
const LIGHT_SCREENSHOT = "packages/Home/Static/img/readme/hero.png";
const DARK_SCREENSHOT = "packages/Home/Static/img/readme/hero-dark.png";
const SCREENSHOT_LINE = `  <picture><source media="(prefers-color-scheme: dark)" srcset="/${DARK_SCREENSHOT}"><img alt="" width="100%" src="/${LIGHT_SCREENSHOT}"></picture>`;
const GITHUB_LIGHT_PAGE = "#ffffff";
const GITHUB_DARK_PAGE = "#0d1117";

// The language switcher: <a href="...">name</a>&nbsp;· on each line.
const SWITCHER_OPEN = '<p align="center">';
const SWITCHER_LINK_START = '  <a href="';
const SWITCHER_SEPARATOR = "&nbsp;\u{00B7}";
const WORD_JOINER = "\u{2060}";
const WORD_JOINER_ENTITY = "&#8288;";
const WIDE_SCRIPT =
  /[\p{Script=Han}\p{Script=Hangul}\p{Script=Hiragana}\p{Script=Katakana}]/u;

// Inline Markdown a Persian line can carry: `code`, **bold** and [text](link).
const CODE_SPAN = /`([^`\n]+)`/g;
const BOLD_SPAN = /\*\*([^*\n]+)\*\*/g;
const LINK_TEXT = /\[([^\]\n]*)\]\([^)\n]*\)/g;
const LETTER_OR_DIGIT = /[\p{L}\p{N}]$/u;

const REPO_ADD = "helm repo add oneuptime https://helm-chart.oneuptime.com/";
const HELM_INSTALL =
  "helm install my-oneuptime oneuptime/oneuptime --set host=oneuptime.example.com";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function exists(relativePath) {
  return fs.existsSync(path.join(REPO_ROOT, relativePath));
}

// The docs' languages but English: the README has one translation for each.
const TRANSLATION_LANGUAGES = fs
  .readdirSync(path.join(REPO_ROOT, DOCS_CONTENT), { withFileTypes: true })
  .filter((entry) => {
    return entry.isDirectory() && entry.name !== "en";
  })
  .map((entry) => {
    return entry.name;
  })
  .sort();

function translationFile(language) {
  return `${TRANSLATIONS_DIR}/README.${language}.md`;
}

const ENGLISH = { language: "en", file: "README.md", text: read("README.md") };

const TRANSLATIONS = TRANSLATION_LANGUAGES.filter((language) => {
  return exists(translationFile(language));
}).map((language) => {
  return {
    language,
    file: translationFile(language),
    text: read(translationFile(language)),
  };
});

const READMES = [ENGLISH, ...TRANSLATIONS];

/*
 * A Markdown file's lines, with every line of a fenced block (its fences
 * too) marked as code.
 */
function linesOf(text) {
  let inFence = false;

  return text.split("\n").map((line, index) => {
    const fence = line.startsWith(FENCE);
    const entry = { number: index + 1, text: line, code: inFence || fence };

    if (fence) {
      inFence = !inFence;
    }

    return entry;
  });
}

/*
 * What a line is, in words every language shares: code and HTML as written
 * (an image's alt text aside, which is translated), and prose by its kind.
 */
function shapeOf(line) {
  if (line.code) {
    return `code ${line.text}`;
  }

  if (line.text === "") {
    return "blank";
  }

  const heading = line.text.match(HEADING);

  if (heading) {
    return `heading ${heading[1].length}`;
  }

  if (line.text.startsWith("- ")) {
    return "list item";
  }

  if (line.text.startsWith("<") || line.text.startsWith("  <")) {
    return `html ${line.text.replace(ALT_TEXT, 'alt=""')}`;
  }

  return "paragraph";
}

function matchesOf(text, pattern) {
  return [...text.matchAll(pattern)].map((match) => {
    return match[1];
  });
}

// Every link and image target outside code, in order, with its line.
function linksOf(text) {
  return linesOf(text)
    .filter((line) => {
      return !line.code;
    })
    .flatMap((line) => {
      return [
        ...matchesOf(line.text, HTML_LINK),
        ...matchesOf(line.text, MARKDOWN_LINK),
      ].map((target) => {
        return { line: line.number, target };
      });
    });
}

function targetsOf(text) {
  return linksOf(text).map((link) => {
    return link.target;
  });
}

/*
 * The names after /docs/ of a link into the website's docs, or null for any
 * other link: https://oneuptime.com/docs/de/installation/docker-compose is
 * ["de", "installation", "docker-compose"].
 */
function docsNamesOf(target) {
  let url;

  try {
    url = new URL(target);
  } catch {
    return null;
  }

  if (url.origin !== WEBSITE_ORIGIN || !url.pathname.startsWith(DOCS_PATH)) {
    return null;
  }

  return url.pathname.slice(DOCS_PATH.length).split("/");
}

function isDocsLink(target) {
  return docsNamesOf(target) !== null;
}

/*
 * A translation's docs link as the English README writes it: the same page,
 * without the language. A link that does not carry the translation's own
 * language is left as it is, so it differs from the English one.
 */
function asEnglishLink(target, language) {
  const names = docsNamesOf(target);

  if (names === null || names[0] !== language) {
    return target;
  }

  const url = new URL(target);
  url.pathname = `${DOCS_PATH}${names.slice(1).join("/")}`;
  return url.toString();
}

function codeBlocksOf(text) {
  const blocks = [];
  let current = null;

  for (const line of text.split("\n")) {
    if (line.startsWith(FENCE)) {
      if (current === null) {
        current = [];
      } else {
        blocks.push(current);
        current = null;
      }
      continue;
    }

    if (current !== null) {
      current.push(line);
    }
  }

  return blocks;
}

// A file's lines without their indentation.
function trimmedLines(text) {
  return text.split("\n").map((line) => {
    return line.trim();
  });
}

// The cells of a Markdown table row, trimmed.
function cellsOf(row) {
  return row
    .split("|")
    .slice(1, -1)
    .map((cell) => {
      return cell.trim();
    });
}

// The value a KEY=value line of an env file gives KEY, or undefined.
function envValue(contents, key) {
  const line = contents.split("\n").find((entry) => {
    return entry.startsWith(`${key}=`);
  });

  return line === undefined ? undefined : line.slice(key.length + 1);
}

function slackInvitesOf(text) {
  return text.match(SLACK_INVITE) || [];
}

function withoutLeftToRightMarks(text) {
  return text.split(LEFT_TO_RIGHT_MARK).join("");
}

// The line numbers (from 0) of a file's fences, opening and closing.
function fenceIndexesOf(text) {
  return text
    .split("\n")
    .map((line, index) => {
      return line.startsWith(FENCE) ? index : -1;
    })
    .filter((index) => {
      return index !== -1;
    });
}

// The last line before `index` that is not blank, and the first one after.
function lineBefore(lines, index) {
  for (let at = index - 1; at >= 0; at--) {
    if (lines[at].trim() !== "") {
      return lines[at];
    }
  }

  return "";
}

function lineAfter(lines, index) {
  for (let at = index + 1; at < lines.length; at++) {
    if (lines[at].trim() !== "") {
      return lines[at];
    }
  }

  return "";
}

/*
 * The language switcher's links, from the first <p align="center"> block:
 * each link's address, its name with &#8288; read as the word joiner it
 * renders, and what follows its </a> on the line.
 */
function switcherOf(text) {
  const lines = text.split("\n");
  const start = lines.indexOf(SWITCHER_OPEN);
  const end = lines.indexOf("</p>", start);

  return lines.slice(start + 1, end).map((line) => {
    const nameStart = line.indexOf('">') + 2;
    const nameEnd = line.indexOf("</a>");

    return {
      line,
      href: line.slice(SWITCHER_LINK_START.length, nameStart - 2),
      name: line
        .slice(nameStart, nameEnd)
        .split(WORD_JOINER_ENTITY)
        .join(WORD_JOINER),
      after: line.slice(nameEnd + "</a>".length),
    };
  });
}

/*
 * Whether a name stays whole on a narrow screen: a browser may break a line
 * between any two Chinese, Japanese or Korean characters, so each two of
 * them need a word joiner between them. Other scripts break only at spaces.
 */
function nameStaysWhole(name) {
  const characters = [...name.split(WORD_JOINER).join("")];

  if (!characters.some((character) => WIDE_SCRIPT.test(character))) {
    return !name.includes(WORD_JOINER);
  }

  return name === characters.join(WORD_JOINER);
}

// An SVG colour's relative luminance, from 0 (black) to 1 (white).
function luminanceOf(hex) {
  const [red, green, blue] = [0, 2, 4].map((offset) => {
    return parseInt(hex.slice(offset, offset + 2), 16) / 255;
  });

  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

function fillsOf(svg) {
  return [...new Set(matchesOf(svg, SVG_FILL))];
}

/*
 * An 8-bit RGB or RGBA PNG's size and the colour of its top-left pixel: the
 * page a screenshot is drawn on. Every row filter predicts that pixel from
 * nothing, so its bytes follow the first row's filter byte as they are.
 */
function pngOf(relativePath) {
  const data = fs.readFileSync(path.join(REPO_ROOT, relativePath));
  const compressed = [];
  let header = null;

  for (let offset = 8; offset < data.length; ) {
    const length = data.readUInt32BE(offset);
    const type = data.toString("latin1", offset + 4, offset + 8);
    const body = data.subarray(offset + 8, offset + 8 + length);

    if (type === "IHDR") {
      header = body;
    }

    if (type === "IDAT") {
      compressed.push(body);
    }

    offset += length + 12;
  }

  const pixels = zlib.inflateSync(Buffer.concat(compressed));

  return {
    width: header.readUInt32BE(0),
    height: header.readUInt32BE(4),
    bitDepth: header[8],
    colourType: header[9],
    page: `#${pixels.subarray(1, 4).toString("hex")}`,
  };
}

/*
 * In a right-to-left line, a neutral character (! / : and the like) that
 * ends an English phrase takes the line's direction and is drawn on the
 * phrase's other side: "**OneUptime is up!** را" shows as "!OneUptime is up"
 * and "`ee/`" as "/ee". A left-to-right mark after it keeps it in place:
 * inside the bold (a mark after the closing ** would stop it closing), or
 * after the code span and the link it is the text of. Lists the spans of a
 * line that end in such a character and lack the mark.
 */
function unmarkedEnglishEndingsOf(line) {
  const missing = [];

  for (const match of line.matchAll(CODE_SPAN)) {
    if (LETTER_OR_DIGIT.test(match[1])) {
      continue;
    }

    let rest = line.slice(match.index + match[0].length);

    if (rest.startsWith("](")) {
      rest = rest.slice(rest.indexOf(")") + 1);
    }

    if (!rest.startsWith(LEFT_TO_RIGHT_MARK)) {
      missing.push(match[0]);
    }
  }

  for (const match of line.matchAll(BOLD_SPAN)) {
    const shown = match[1].replace(LINK_TEXT, "$1");

    if (!shown.endsWith(LEFT_TO_RIGHT_MARK) && !LETTER_OR_DIGIT.test(shown)) {
      missing.push(match[0]);
    }
  }

  return missing;
}

const byLanguage = READMES.map((readme) => {
  return [readme.language, readme];
});

const translationsByLanguage = TRANSLATIONS.map((readme) => {
  return [readme.language, readme];
});

describe("the README's translations", () => {
  test("there is one for every docs language, and no other", () => {
    expect(TRANSLATION_LANGUAGES.length).toBeGreaterThanOrEqual(16);
    expect(
      TRANSLATIONS.map((readme) => {
        return readme.language;
      }),
    ).toEqual(TRANSLATION_LANGUAGES);

    const translationFiles = fs
      .readdirSync(path.join(REPO_ROOT, TRANSLATIONS_DIR))
      .filter((file) => {
        return README_TRANSLATION.test(file);
      })
      .map((file) => {
        return file.match(README_TRANSLATION)[1];
      })
      .sort();

    expect(translationFiles).toEqual(TRANSLATION_LANGUAGES);
  });

  test("the language switcher lists every README once", () => {
    const switcher = ENGLISH.text.slice(0, ENGLISH.text.indexOf("</p>"));

    expect(matchesOf(switcher, HTML_LINK).sort()).toEqual(
      [
        "/README.md",
        ...TRANSLATION_LANGUAGES.map((language) => {
          return `/${translationFile(language)}`;
        }),
      ].sort(),
    );
  });

  test.each(translationsByLanguage)(
    "%s keeps the English layout line for line",
    (_language, readme) => {
      expect(linesOf(readme.text).map(shapeOf)).toEqual(
        linesOf(ENGLISH.text).map(shapeOf),
      );
    },
  );

  test.each(translationsByLanguage)(
    "%s has the English code blocks and images",
    (_language, readme) => {
      expect(codeBlocksOf(readme.text)).toEqual(codeBlocksOf(ENGLISH.text));
      expect(matchesOf(readme.text, IMAGE_SOURCE)).toEqual(
        matchesOf(ENGLISH.text, IMAGE_SOURCE),
      );
    },
  );

  test.each(translationsByLanguage)(
    "%s links what the English README links, on the same lines, and the docs in its own language",
    (language, readme) => {
      const links = linksOf(readme.text);

      expect(
        links.map((link) => {
          return {
            line: link.line,
            target: asEnglishLink(link.target, language),
          };
        }),
      ).toEqual(linksOf(ENGLISH.text));

      const docsLinks = links.filter((link) => {
        return isDocsLink(link.target);
      });

      expect(docsLinks.length).toBeGreaterThanOrEqual(10);
      for (const link of docsLinks) {
        expect({
          link: link.target,
          language: docsNamesOf(link.target)[0],
        }).toEqual({ link: link.target, language });
      }
    },
  );

  test("the English README links the docs without a language, so they open in English", () => {
    const docsLinks = linksOf(ENGLISH.text).filter((link) => {
      return isDocsLink(link.target);
    });

    expect(docsLinks.length).toBeGreaterThanOrEqual(10);
    for (const link of docsLinks) {
      const first = docsNamesOf(link.target)[0];

      expect({
        link: link.target,
        language: TRANSLATION_LANGUAGES.includes(first),
      }).toEqual({ link: link.target, language: false });
    }
  });

  test("a docs link in another language, or on another site, is told apart", () => {
    expect(
      asEnglishLink(
        "https://oneuptime.com/docs/de/installation/docker-compose",
        "de",
      ),
    ).toBe("https://oneuptime.com/docs/installation/docker-compose");
    expect(
      asEnglishLink(
        "https://oneuptime.com/docs/fr/installation/docker-compose",
        "de",
      ),
    ).toBe("https://oneuptime.com/docs/fr/installation/docker-compose");
    expect(docsNamesOf("https://oneuptime.com.example.org/docs/de/a")).toBe(
      null,
    );
    expect(docsNamesOf("https://oneuptime.com/pricing")).toBe(null);
    expect(docsNamesOf("/README.md")).toBe(null);
    expect(docsNamesOf("mailto:sales@oneuptime.com")).toBe(null);
  });
});

describe("the README's links", () => {
  test.each(byLanguage)(
    "%s links only full https URLs, mailto: addresses and paths from the repository root",
    (_language, readme) => {
      const links = linksOf(readme.text);

      expect(links.length).toBeGreaterThan(30);
      expect(
        links.filter((link) => {
          return !ALLOWED_LINK.test(link.target);
        }),
      ).toEqual([]);
    },
  );

  test.each(byLanguage)(
    "every path %s links names a file or directory in the repository",
    (_language, readme) => {
      const missing = linksOf(readme.text)
        .filter((link) => {
          return link.target.startsWith("/");
        })
        .map((link) => {
          return decodeURIComponent(link.target.split("#")[0].split("?")[0]);
        })
        .filter((target) => {
          return !exists(target.slice(1));
        });

      expect(missing).toEqual([]);
    },
  );
});

describe("what the README says OneUptime is", () => {
  const introIndex = ENGLISH.text.split("\n").findIndex((line) => {
    return line.startsWith(
      "OneUptime is an open-source observability platform.",
    );
  });

  // A line without the right-to-left mark a Persian line can open with.
  function withoutMark(line) {
    return line.startsWith(RIGHT_TO_LEFT_MARK)
      ? line.slice(RIGHT_TO_LEFT_MARK.length)
      : line;
  }

  function introOf(readme) {
    return withoutMark(readme.text.split("\n")[introIndex]);
  }

  // The first paragraph of the docs' Getting Started page, after its title.
  function docsIntroOf(language) {
    const lines = read(`${DOCS_CONTENT}/${language}/${GETTING_STARTED}`).split(
      "\n",
    );

    return withoutMark(
      lines.find((line, index) => {
        return index > 0 && line.trim() !== "";
      }),
    );
  }

  test("the English intro is where the translations' intros are", () => {
    expect(introIndex).toBeGreaterThan(20);
  });

  test.each(byLanguage)(
    "%s opens with the docs' own Getting Started paragraph in its language",
    (language, readme) => {
      const intro = introOf(readme);
      const docsIntro = docsIntroOf(language);

      expect(intro.length).toBeGreaterThan(100);
      // The docs' paragraph ends by offering OneUptime Cloud or your own
      // servers; the README says that on a line of its own, linking Cloud.
      expect({ language, prefix: docsIntro.startsWith(intro) }).toEqual({
        language,
        prefix: true,
      });
      expect(docsIntro.length - intro.length).toBeLessThan(120);
    },
  );

  test("the chart's README describes OneUptime in the README's words", () => {
    const description = `${introOf(ENGLISH).split(". ").slice(0, 2).join(". ")}.`;

    expect(description).toBe(
      "OneUptime is an open-source observability platform. It checks that your websites, APIs and servers work, collects the logs, metrics and traces your apps send, pages whoever is on call when something breaks, and tells your customers on a status page.",
    );
    expect(read(CHART_README).split(WHITESPACE).join(" ")).toContain(
      description,
    );
  });

  test("the chart's README links the website over https, as the README does", () => {
    expect(read(CHART_README)).toContain(
      "- **Website:** [oneuptime.com](https://oneuptime.com)",
    );
    expect(targetsOf(read(CHART_README))).not.toContain(
      "http://www.oneuptime.com",
    );
  });
});

describe("installing with Docker Compose", () => {
  const packageJson = JSON.parse(read("package.json"));
  const configExample = read("config.example.env");
  const quickStart = codeBlocksOf(ENGLISH.text)[QUICK_START_BLOCK];

  test.each(byLanguage)(
    "%s offers the one-line installer first, the command the Docker Compose guide gives",
    (_language, readme) => {
      expect(codeBlocksOf(readme.text)[INSTALLER_BLOCK]).toEqual([INSTALLER]);
      expect(read(`${DOCS_CONTENT}/en/${COMPOSE_GUIDE}`).split("\n")).toContain(
        INSTALLER,
      );
      // The website serves the script the command fetches, which asks for HOST.
      expect(read("rust/crates/ou-home/src/server.rs")).toContain(
        '.get("/install.sh", get(handle_install_sh))',
      );
      expect(read("packages/Home/Scripts/Install.sh")).toContain(
        "Which address will people use to open OneUptime?",
      );
    },
  );

  test.each(byLanguage)(
    "%s quotes the line npm start ends with",
    (_language, readme) => {
      // Persian keeps the "!" beside "up" with a left-to-right mark, which
      // nobody sees.
      expect(withoutLeftToRightMarks(readme.text)).toContain(
        "**OneUptime is up!**",
      );
    },
  );

  test("npm start ends with the status check, which says OneUptime is up only once the backend holds ready", () => {
    const statusCheck = read("Tests/Scripts/status-check.sh");

    // Then only the removal of a Valkey that OneUptime runs without now (#18704), and the doctor's quiet run, which says what needs attention (#6826); its full run when the check fails (#12806).
    expect(
      packageJson.scripts.start.endsWith(
        "&& sh ./Scripts/Install/DoctorOnFailure.sh npm run status-check && node ./Scripts/Install/StopTurnedOffServices.js --after-start && node ./Scripts/Install/Doctor.js --after-start",
      ),
    ).toBe(true);
    expect(packageJson.scripts["status-check"]).toContain(
      "bash ./Tests/Scripts/status-check.sh",
    );
    expect(statusCheck.indexOf("Backend held ready across")).toBeGreaterThan(0);
    expect(statusCheck.indexOf("OneUptime is up!")).toBeGreaterThan(
      statusCheck.indexOf("Backend held ready across"),
    );
  });

  test.each(byLanguage)(
    "%s sends the reader to http://localhost, where a new config.env serves OneUptime",
    (_language, readme) => {
      expect(readme.text).toContain("`http://localhost`");
      expect(envValue(configExample, "HOST")).toBe("localhost");
      expect(envValue(configExample, "HTTP_PROTOCOL")).toBe("http");
      expect(envValue(configExample, "ONEUPTIME_HTTP_PORT")).toBe("80");
    },
  );

  /*
   * #12837: the first account becomes the instance's admin, and only a
   * sign-up that holds the server's setup token creates it. npm start prints
   * the link that holds it once OneUptime is up (Tests/Scripts/status-check.sh).
   */
  test("only the sign-up link npm start prints creates the first account, the instance's admin", () => {
    const authRouter = read("rust/crates/ou-auth/src/router/account.rs");
    const statusCheck = read("Tests/Scripts/status-check.sh");

    expect(authRouter).toContain("first_admin::setup_token_matches(");
    expect(authRouter).toContain("is_creating_first_admin");
    expect(statusCheck).toContain("/accounts/register?setup=$(url_encode");
    expect(statusCheck.indexOf("/accounts/register?setup=")).toBeGreaterThan(
      statusCheck.indexOf("OneUptime is up!"),
    );
    expect(ENGLISH.text).toContain(
      "it prints the sign-up link that creates the instance's admin account, on `http://localhost` or your server's address: open it and sign up. Only that link, which holds your server's setup token, can create the first account.",
    );
  });

  test.each(byLanguage)(
    "%s says to set HOST in config.env on a server, the setting every container reads",
    (_language, readme) => {
      expect(readme.text).toContain("`HOST`");
      expect(readme.text).toContain("`config.env`");
      expect(trimmedLines(read("docker-compose.base.yml"))).toContain(
        "HOST: ${HOST}",
      );
    },
  );

  test("HOST is set in step 3, inside the block, before step 4 starts OneUptime, in the words of the guide's Set the host name step", () => {
    const guide = read(`${DOCS_CONTENT}/en/${COMPOSE_GUIDE}`);
    const hostStep = guide.indexOf("### Set the host name");
    const startStep = guide.indexOf("### Start OneUptime");
    const guideWords =
      "the domain name or IP address people will use to reach OneUptime";
    const localhostWords =
      "Keep `localhost` only to try OneUptime on your own computer.";

    expect(quickStart).toContain("cp config.example.env config.env");
    // Copying the block cannot skip HOST: step 3 sets it, after the copy
    // and before the start.
    expect(quickStart.indexOf(HOST_STEP)).toBeGreaterThan(
      quickStart.indexOf("cp config.example.env config.env"),
    );
    expect(
      quickStart.slice(quickStart.indexOf("# 4. Start everything")),
    ).toEqual(["# 4. Start everything", "npm start"]);
    // The guide sets the host name before it starts OneUptime, and so does
    // the README, in the same words.
    expect(hostStep).toBeGreaterThan(0);
    expect(startStep).toBeGreaterThan(hostStep);
    expect(guide.slice(hostStep, startStep)).toContain(
      `Open \`config.env\` and set \`HOST\` to ${guideWords}, without \`http://\`. ${localhostWords}`,
    );
    expect(ENGLISH.text).toContain(
      `In step 3, put ${guideWords} in place of \`<your-address>\`, without \`http://\`: that is \`HOST\` in \`config.env\`. ${localhostWords}`,
    );
  });

  test.each(byLanguage)(
    "%s says to set HOST before the commands, not after them",
    (_language, readme) => {
      const lines = readme.text.split("\n");
      const fences = fenceIndexesOf(readme.text);
      const open = fences[2 * QUICK_START_BLOCK];
      const close = fences[2 * QUICK_START_BLOCK + 1];
      const before = lineBefore(lines, open);
      const nextHeading = lines.findIndex((line, index) => {
        return index > close && HEADING.test(line);
      });
      const afterBlock = lines.slice(close + 1, nextHeading);

      // The paragraph right above the block: the address in place of the
      // placeholder in step 3, HOST in config.env, without http://, localhost
      // only on your own computer.
      for (const words of [
        "`<your-address>`",
        "`HOST`",
        "`config.env`",
        "`http://`",
        "`localhost`",
      ]) {
        expect({ words, said: before.includes(words) }).toEqual({
          words,
          said: true,
        });
      }
      expect(before).toMatch(STEP_THREE);
      // And the paragraph below it no longer asks for it, after the fact.
      expect(afterBlock.join("\n")).not.toContain("`HOST`");
      expect(afterBlock.join("\n")).toContain("`http://localhost`");
    },
  );

  test.each(byLanguage)(
    "%s asks for the memory its own Docker Compose guide gives as the minimum",
    (language, readme) => {
      const english = read(`${DOCS_CONTENT}/en/${COMPOSE_GUIDE}`).split("\n");
      const memoryRow = english.findIndex((line) => {
        return line.startsWith("| **Memory**");
      });

      expect(cellsOf(english[memoryRow])).toEqual([
        "**Memory**",
        "16 GB",
        "8 GB",
      ]);

      // The guide's translations keep its lines, so the row is on the same one.
      const row = read(`${DOCS_CONTENT}/${language}/${COMPOSE_GUIDE}`).split(
        "\n",
      )[memoryRow];
      const minimum = cellsOf(row)[2];

      expect(minimum.length).toBeGreaterThan(0);
      expect(readme.text).toContain(minimum);
    },
  );

  test("the README names the server and tools the guide asks for", () => {
    const guide = read(`${DOCS_CONTENT}/en/${COMPOSE_GUIDE}`);

    expect(guide).toContain(
      "- **Docker** with the **Docker Compose v2** plugin (the `docker compose` command).",
    );
    expect(guide).toContain("- **Git**, to fetch OneUptime.");
    expect(guide).toContain("- **Node.js and npm**");
    expect(guide).toContain("Debian, Ubuntu or RHEL-based Linux");
    expect(ENGLISH.text).toContain(
      "You need a Linux server with at least 8 GB of memory. On a new Ubuntu, Debian or RHEL-based server, one command installs Docker, Git and Node.js where they are missing, asks for the address people will use and starts OneUptime:",
    );
    expect(ENGLISH.text).toContain(
      "Or do it step by step, with Docker, Docker Compose, Git and Node.js installed.",
    );

    for (const readme of READMES) {
      for (const name of ["Linux", "Docker Compose", "Git", "Node.js"]) {
        expect({
          readme: readme.language,
          name,
          named: readme.text.includes(name),
        }).toEqual({ readme: readme.language, name, named: true });
      }
    }
  });
});

describe("installing with Helm", () => {
  const chartReadme = read(CHART_README);
  const chartInstallation = read(`${CHART_DIR}/docs/installation.md`);

  test.each(byLanguage)(
    "%s gives the two Helm commands",
    (_language, readme) => {
      expect(codeBlocksOf(readme.text)[HELM_BLOCK]).toEqual([
        REPO_ADD,
        HELM_INSTALL,
      ]);
    },
  );

  test("the repository is the one the chart's README and installation guide add", () => {
    expect(trimmedLines(chartReadme)).toContain(REPO_ADD);
    expect(trimmedLines(chartInstallation)).toContain(REPO_ADD);
  });

  test("the chart is the one this repository builds, under the release name the chart's README installs, upgrades and uninstalls", () => {
    const chart = yaml.load(read(`${CHART_DIR}/Chart.yaml`));
    const [, , release, reference] = HELM_INSTALL.split(" ");
    const [repository, chartName] = reference.split("/");

    expect(REPO_ADD.split(" ")[3]).toBe(repository);
    expect(chart.name).toBe(chartName);
    expect(trimmedLines(chartReadme)).toContain(
      `helm install ${release} ${reference} -f values.yaml`,
    );
    expect(trimmedLines(chartReadme)).toContain(`helm uninstall ${release}`);
    expect(trimmedLines(chartInstallation)).toContain(
      `helm upgrade ${release} ${reference} -f values.yaml`,
    );
  });

  test("--set host= sets a value the chart has, which otherwise says localhost", () => {
    const schema = JSON.parse(read(`${CHART_DIR}/values.schema.json`));
    const values = yaml.load(read(`${CHART_DIR}/values.yaml`));

    expect(HELM_INSTALL.endsWith(" --set host=oneuptime.example.com")).toBe(
      true,
    );
    expect(schema.additionalProperties).toBe(false);
    expect(schema.properties.host.type).toBe("string");
    expect(values.host).toBe("localhost");
  });

  test.each(byLanguage)(
    "%s says what host is for before the Helm commands, and the chart's README after them",
    (_language, readme) => {
      const lines = readme.text.split("\n");
      const fences = fenceIndexesOf(readme.text);

      const open = fences[2 * HELM_BLOCK];
      const close = fences[2 * HELM_BLOCK + 1];

      expect(fences).toHaveLength(6);
      expect(lineBefore(lines, open)).toContain("`host`");
      expect(lineAfter(lines, close)).not.toContain("`host`");
      expect(lineAfter(lines, close)).toContain(`(/${CHART_README})`);
    },
  );
});

describe("the addresses the README gives", () => {
  test.each(byLanguage)(
    "%s signs up where the website's Get started button does",
    (_language, readme) => {
      expect(targetsOf(readme.text)).toContain(
        `${WEBSITE_ORIGIN}/accounts/register`,
      );
      expect(
        read("rust/crates/ou-home/templates/Partials/home-hero.html.j2"),
      ).toContain('href="/accounts/register"');
      expect(read("packages/App/FeatureSet/Accounts/src/App.tsx")).toContain(
        '<Route path="/accounts/register" element={<RegisterPage />} />',
      );
    },
  );

  /*
   * Where "no card" stops (#8246, #8422). A project needs no card on
   * OneUptime Cloud, but every monitor except a Manual one is billed as it
   * is used, so on the Free plan the first website check asks for a payment
   * method. The README said "The free plan needs no credit card." It says
   * what the Dashboard's Welcome page says on Cloud, in its language's
   * Dashboard words.
   */
  const WELCOME = read(
    "packages/App/FeatureSet/Dashboard/src/Pages/Onboarding/Welcome.tsx",
  );
  const WELCOME_CARD_LINE = (WELCOME.match(
    /WELCOME_CARD_LINE: string = translationKey\(\s*"([^"]+)"/,
  ) || [])[1];

  function dashboardWords(language, key) {
    const find = (node) => {
      if (!node || typeof node !== "object") {
        return undefined;
      }

      if (typeof node[key] === "string") {
        return node[key];
      }

      for (const value of Object.values(node)) {
        const found = find(value);

        if (found) {
          return found;
        }
      }

      return undefined;
    };

    return find(
      JSON.parse(
        read(`packages/App/FeatureSet/Dashboard/src/Locales/${language}.json`),
      ),
    );
  }

  // The line that links sign-up: "Sign up and create a project. ..."
  function signUpLineOf(text) {
    return text.split("\n").find((line) => {
      return line.includes(`(${WEBSITE_ORIGIN}/accounts/register)`);
    });
  }

  test("Welcome says where no card stops, on OneUptime Cloud only", () => {
    const billing = WELCOME.indexOf("{BILLING_ENABLED && (");
    const drawn = WELCOME.indexOf(
      "translator.translateText(WELCOME_CARD_LINE)",
    );

    expect(WELCOME_CARD_LINE).toBe(
      "A project needs no card. On the Free plan, checking a website needs a payment method.",
    );
    expect(billing).toBeGreaterThan(0);
    expect(drawn).toBeGreaterThan(billing);
    expect(drawn - billing).toBeLessThan(200);
  });

  test.each(byLanguage)(
    "%s says where no card stops, in the words Welcome says it in",
    (language, readme) => {
      const words = dashboardWords(language, WELCOME_CARD_LINE);

      expect([language, typeof words]).toEqual([language, "string"]);
      expect(signUpLineOf(readme.text)).toContain(words);
    },
  );

  test("the English no longer says the free plan needs no card", () => {
    expect(ENGLISH.text).not.toContain("The free plan needs no credit card.");
    expect(signUpLineOf(ENGLISH.text)).toBe(
      `[Sign up](${WEBSITE_ORIGIN}/accounts/register) and create a project. ${WELCOME_CARD_LINE}`,
    );
  });

  /*
   * The Dashboard's Help menu opens the chat the server's Help and Support
   * settings name (Admin Dashboard > Settings > Help and Support, #10864):
   * on a server that keeps the default, OneUptime's community Slack,
   * ONEUPTIME_CHAT_URL, which getChatLink gives for the Default choice
   * (Common's HelpAndSupport.test.ts holds it to that).
   */
  const DASHBOARD_HELP =
    "packages/App/FeatureSet/Dashboard/src/Components/Header/Help.tsx";
  const HELP_AND_SUPPORT =
    "packages/Common/Types/HelpAndSupport/HelpAndSupport.ts";

  // The chat the Default choice opens, as HelpAndSupport.ts spells it.
  function defaultChatOf(text) {
    const match = /export const ONEUPTIME_CHAT_URL: string =\s*"([^"]*)";/.exec(
      text,
    );

    return match ? match[1] : undefined;
  }

  test("the Dashboard's Help menu opens the chat getChatLink gives: OneUptime's Slack, by default", () => {
    const help = read(DASHBOARD_HELP);
    const settings = read(HELP_AND_SUPPORT);

    expect(help).toContain(
      "const chat: ChatLink | null = getChatLink(helpAndSupport);",
    );
    expect(help).toContain("url: URL.fromStringLenient(chat.url),");
    expect(settings).toContain(
      "const url: string | null = getLink(setting, ONEUPTIME_CHAT_URL);",
    );
    expect(slackInvitesOf(defaultChatOf(settings) || "")).toEqual([
      defaultChatOf(settings),
    ]);
  });

  test.each(byLanguage)(
    "%s invites to the Slack the Dashboard's Help menu and the website's Support page open",
    (_language, readme) => {
      const invites = slackInvitesOf(readme.text);

      expect(invites).toHaveLength(1);
      expect(defaultChatOf(read(HELP_AND_SUPPORT))).toBe(invites[0]);
      expect(
        slackInvitesOf(read("rust/crates/ou-home/templates/support.html.j2")),
      ).toContain(invites[0]);
    },
  );

  test.each(byLanguage)(
    "%s gives the website's support address and the Enterprise docs page's sales address",
    (_language, readme) => {
      expect(targetsOf(readme.text)).toContain("mailto:support@oneuptime.com");
      expect(targetsOf(readme.text)).toContain("mailto:sales@oneuptime.com");
      expect(read("rust/crates/ou-home/templates/support.html.j2")).toContain(
        'href="mailto:support@oneuptime.com"',
      );
      expect(read(`${DOCS_CONTENT}/en/self-hosted/enterprise.md`)).toContain(
        "sales@oneuptime.com",
      );
    },
  );

  test("SECURITY.md says how to report a vulnerability privately, and CONTRIBUTING.md how pull requests and licensing work", () => {
    expect(targetsOf(read(".github/SECURITY.md"))).toContain(
      "https://github.com/OneUptime/oneuptime/security/advisories/new",
    );

    const contributing = read(".github/CONTRIBUTING.md");

    expect(contributing).toContain(
      "All Code Changes Happen Through Pull Requests",
    );
    expect(contributing).toContain("## Licensing of contributions");
    expect(ENGLISH.text).toContain(
      "Report a security vulnerability privately, as [SECURITY.md](/.github/SECURITY.md) explains.",
    );
    expect(ENGLISH.text).toContain(
      "the [contributing guidelines](/.github/CONTRIBUTING.md) explain how pull requests and licensing work.",
    );
  });
});

describe("the top of the README", () => {
  test.each(byLanguage)(
    "%s shows the logo in GitHub's theme: light text on a dark page",
    (_language, readme) => {
      expect(readme.text.split("\n")).toContain(LOGO_LINE);
    },
  );

  test.each(byLanguage)(
    "%s shows the product on GitHub's own page, light or dark, and says in words what it shows",
    (_language, readme) => {
      const line = readme.text.split("\n").find((text) => {
        return text.replace(ALT_TEXT, 'alt=""') === SCREENSHOT_LINE;
      });

      expect(line).toBeDefined();
      expect(line.match(ALT_TEXT)[0]).toContain("OneUptime AI");
    },
  );

  test("the dark screenshot is the light one's size, drawn on GitHub's dark page instead of its white one", () => {
    const light = pngOf(LIGHT_SCREENSHOT);
    const dark = pngOf(DARK_SCREENSHOT);

    for (const screenshot of [light, dark]) {
      expect(screenshot.bitDepth).toBe(8);
      expect([2, 6]).toContain(screenshot.colourType);
    }
    expect({ width: dark.width, height: dark.height }).toEqual({
      width: light.width,
      height: light.height,
    });
    expect(light.page).toBe(GITHUB_LIGHT_PAGE);
    expect(dark.page).toBe(GITHUB_DARK_PAGE);
  });

  test("the dark logo is the light one drawn in a light colour, the pair the docs' header shows", () => {
    const light = read(LIGHT_LOGO);
    const dark = read(DARK_LOGO);
    const header = read(
      "packages/App/FeatureSet/Docs/Views/Partials/Header.ejs",
    );

    // The same drawing, only its colours differ.
    expect(light.replace(SVG_FILL, 'fill=""')).toBe(
      dark.replace(SVG_FILL, 'fill=""'),
    );
    expect(Math.min(...fillsOf(light).map(luminanceOf))).toBeLessThan(0.2);
    expect(Math.max(...fillsOf(dark).map(luminanceOf))).toBeGreaterThan(0.8);
    /*
     * The header links its files by their content (#12398,
     * Docs/Utils/DocsStaticAssets.ts), or by their plain address under
     * /docs/static where a page is rendered without it.
     */
    expect(header).toContain("return '/docs/static' + assetPath;");
    expect(header).toContain(
      "src=\"<%= docsStatic('/images/logo-light.svg') %>\"",
    );
    expect(header).toContain(
      "src=\"<%= docsStatic('/images/logo-dark.svg') %>\"",
    );
  });

  test.each(byLanguage)(
    "%s keeps every language's dot with the name before it, so no wrapped line starts with one",
    (_language, readme) => {
      const links = switcherOf(readme.text);

      expect(links).toHaveLength(TRANSLATION_LANGUAGES.length + 1);
      for (const link of links.slice(0, -1)) {
        expect({ name: link.name, after: link.after }).toEqual({
          name: link.name,
          after: SWITCHER_SEPARATOR,
        });
      }
      expect(links[links.length - 1].after).toBe("");
    },
  );

  test.each(byLanguage)(
    "%s keeps every language's name whole on a narrow screen",
    (_language, readme) => {
      const broken = switcherOf(readme.text).filter((link) => {
        return !nameStaysWhole(link.name);
      });

      expect(broken).toEqual([]);
    },
  );

  test("the switcher checks catch a name that can split and a dot that can start a line", () => {
    const [english, korean] = switcherOf(
      [
        SWITCHER_OPEN,
        '  <a href="/README.md">English</a> \u{00B7}',
        '  <a href="/Docs/translations/README.ko.md">\u{D55C}\u{AD6D}\u{C5B4}</a>',
        "</p>",
      ].join("\n"),
    );

    expect(english.after).not.toBe(SWITCHER_SEPARATOR);
    expect(nameStaysWhole(english.name)).toBe(true);
    expect(korean.href).toBe("/Docs/translations/README.ko.md");
    expect(nameStaysWhole(korean.name)).toBe(false);
    expect(
      nameStaysWhole(["\u{D55C}", "\u{AD6D}", "\u{C5B4}"].join(WORD_JOINER)),
    ).toBe(true);
    expect(nameStaysWhole(`Eng${WORD_JOINER}lish`)).toBe(false);
  });
});

describe("what the README calls the editions", () => {
  const englishLines = ENGLISH.text.split("\n");
  const licenseIndex = englishLines.indexOf("## License") + 2;
  const communityIndex = englishLines.findIndex((line) => {
    return line.startsWith("- **Community Edition**: ");
  });
  const enterpriseIndex = englishLines.findIndex((line) => {
    return line.startsWith("- **Enterprise Edition**: ");
  });

  test("the License paragraph closes the README, after the editions list", () => {
    // The file ends with a newline, so its last line is empty.
    expect(licenseIndex).toBe(englishLines.length - 2);
    expect(communityIndex).toBeGreaterThan(0);
    expect(enterpriseIndex).toBe(communityIndex + 1);
    expect(licenseIndex).toBeGreaterThan(enterpriseIndex);
  });

  test.each(byLanguage)(
    "%s names the editions in its License section as its editions list does",
    (_language, readme) => {
      const lines = readme.text.split("\n");

      expect(lines[communityIndex]).toContain("Community Edition**");
      expect(lines[enterpriseIndex]).toContain("Enterprise Edition**");
      expect(lines[licenseIndex]).toContain("Community Edition");
      expect(lines[licenseIndex]).toContain("Enterprise Edition");
    },
  );
});

describe("Persian keeps English punctuation in place", () => {
  const persian = TRANSLATIONS.find((readme) => {
    return readme.language === "fa";
  });

  test("there is a Persian README to check", () => {
    expect(persian).toBeDefined();
  });

  test("every English phrase that ends in punctuation is followed by a left-to-right mark", () => {
    const unmarked = linesOf(persian.text)
      .filter((line) => {
        return !line.code && !shapeOf(line).startsWith("html");
      })
      .flatMap((line) => {
        return unmarkedEnglishEndingsOf(line.text).map((span) => {
          return `${line.number}: ${span}`;
        });
      });

    expect(unmarked).toEqual([]);
    // The places this matters today.
    expect(persian.text).toContain(`**OneUptime is up!${LEFT_TO_RIGHT_MARK}**`);
    expect(persian.text).toContain(`[\`ee/\`](/ee)${LEFT_TO_RIGHT_MARK}`);
  });

  test("the check catches the spans a right-to-left line would turn around", () => {
    const up =
      "\u{067E}\u{06CC}\u{0627}\u{0645} **OneUptime is up!** \u{0631}\u{0627}";
    const folder =
      "\u{067E}\u{0648}\u{0634}\u{0647} [`ee/`](/ee). \u{0627}\u{06CC}\u{0646}";
    const address =
      "\u{0628}\u{062F}\u{0648}\u{0646} `http://`. \u{0641}\u{0642}\u{0637}";

    expect(unmarkedEnglishEndingsOf(up)).toEqual(["**OneUptime is up!**"]);
    expect(unmarkedEnglishEndingsOf(folder)).toEqual(["`ee/`"]);
    expect(unmarkedEnglishEndingsOf(address)).toEqual(["`http://`"]);
    expect(
      unmarkedEnglishEndingsOf(
        up.replace("up!**", `up!${LEFT_TO_RIGHT_MARK}**`),
      ),
    ).toEqual([]);
    expect(
      unmarkedEnglishEndingsOf(
        folder.replace("(/ee)", `(/ee)${LEFT_TO_RIGHT_MARK}`),
      ),
    ).toEqual([]);
    // Spans that end in a letter, and labels whose colon is the line's own.
    expect(
      unmarkedEnglishEndingsOf(
        "- **[\u{200F}OneUptime AI](https://oneuptime.com/docs/fa/ai/ai-sre)**: `npm start`",
      ),
    ).toEqual([]);
  });
});

/*
 * An agent reading the repository learns from the README how to connect to
 * OneUptime, so every language gives the address the MCP Registry lists,
 * beside the docs page in its own language.
 */
describe("the MCP server", () => {
  const registryEntry = JSON.parse(read("Scripts/MCP/server.json"));
  const address = registryEntry.remotes[0].url;

  test.each(byLanguage)(
    "%s gives the address the MCP Registry lists",
    (_language, readme) => {
      expect(readme.text).toContain(`(\`${address}\`)`);
    },
  );

  test.each(byLanguage)(
    "%s links the MCP server docs in its own language",
    (language, readme) => {
      const docs =
        language === "en"
          ? "https://oneuptime.com/docs/ai/mcp-server"
          : `https://oneuptime.com/docs/${language}/ai/mcp-server`;

      expect(readme.text).toContain(`](${docs})`);
    },
  );
});

describe("the README stays plain", () => {
  test.each(byLanguage)("%s has no emoji", (_language, readme) => {
    const lines = readme.text.split("\n").filter((line) => {
      return EMOJI.test(line);
    });

    expect(lines).toEqual([]);
  });

  test("the emoji check catches the emoji the README used to carry, and nothing a language writes", () => {
    for (const line of [
      "## \u{26A1} Quick Start",
      "### \u{2601}\u{FE0F} OneUptime Cloud, the easy way",
      "- \u{2B50} **Star this repo**",
      "<sub>Made with \u{2764}\u{FE0F} by the OneUptime team</sub>",
      "<b>\u{1F680} Try OneUptime Cloud</b>",
    ]) {
      expect(EMOJI.test(line)).toBe(true);
    }

    for (const readme of READMES) {
      expect(EMOJI.test(readme.text.split("\n").slice(0, 20).join("\n"))).toBe(
        false,
      );
    }
  });
});

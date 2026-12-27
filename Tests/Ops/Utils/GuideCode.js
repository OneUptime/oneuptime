"use strict";

/**
 * The code a guide of the docs shows, as it stands on the page: for suites
 * that run what the page tells people to run.
 */

const FENCE = "```";
const FENCE_OPENS = /^```(\S+)(?: title="([^"]+)")?$/;

/**
 * The lines of `markdown` under `heading` ("### Use your own reverse proxy"),
 * up to the next heading of its level or above it. A "#" in a code block is a
 * comment, not a heading.
 */
function sectionOf(markdown, heading) {
  const lines = markdown.split("\n");
  const start = lines.indexOf(heading);

  if (start < 0) {
    throw new Error(`The guide has no "${heading}"`);
  }

  const level = heading.indexOf(" ");
  let isCode = false;
  const end = lines.findIndex((line, index) => {
    if (line.startsWith(FENCE)) {
      isCode = !isCode;
    }

    return (
      !isCode &&
      index > start &&
      /^#+ /.test(line) &&
      line.indexOf(" ") <= level
    );
  });

  return lines.slice(start + 1, end < 0 ? undefined : end);
}

/** The code blocks of `lines`, in order: [{ language, title, text }]. */
function codeOf(lines) {
  const blocks = [];
  let block = null;

  for (const line of lines) {
    if (block && line === FENCE) {
      blocks.push(block);
      block = null;
    } else if (block) {
      block.text += `${line}\n`;
    } else {
      const opens = FENCE_OPENS.exec(line);

      if (opens) {
        block = { language: opens[1], title: opens[2] || "", text: "" };
      }
    }
  }

  return blocks;
}

/** The tabs of `lines`, in order: a Map of each tab's name and its code blocks. */
function tabsOf(lines) {
  const tabs = new Map();
  let name = null;
  let own = [];

  for (const line of lines) {
    if (line.startsWith("@tab ") || line === ":::") {
      if (name) {
        tabs.set(name, codeOf(own));
      }

      name = line.startsWith("@tab ") ? line.slice("@tab ".length) : null;
      own = [];
    } else {
      own.push(line);
    }
  }

  return tabs;
}

/** The KEY=value lines of a config.env block, by key. */
function settingsOf(text) {
  return Object.fromEntries(
    text
      .split("\n")
      .filter((line) => {
        return /^[A-Z][A-Z0-9_]*=/.test(line);
      })
      .map((line) => {
        const at = line.indexOf("=");

        return [line.slice(0, at), line.slice(at + 1)];
      }),
  );
}

module.exports = { sectionOf, codeOf, tabsOf, settingsOf };

"use strict";

/** Somebody who has the public status page open while OneUptime is updated. */

const { sleep } = require("./Client");

// How long a browser waits for an answer here.
const PATIENCE = 15 * 1000;

/*
 * What a browser asks for that opens the page: the page, its scripts and
 * styles, and what they read. Answers with what a visitor sees where something
 * of it does not come, a line each, and nothing after an error instead of the
 * page.
 */
const visit = async (server, pageId) => {
  const wrong = [];
  const ask = async (path, words, otherwise) => {
    const { status, text, error } = await server.request(path, {
      timeout: PATIENCE,
    });
    if (status !== 200 || !text.includes(words)) {
      wrong.push(`${otherwise} (${path}: ${error || status})`);
    }

    return text;
  };

  const page = await ask(
    `/status-page/${pageId}`,
    "<script",
    "an error instead of the page",
  );
  if (wrong.length > 0) {
    return wrong;
  }
  const files = [...page.matchAll(/(?:src|href)="(\/[^"]+\.(js|css))"/g)];
  for (const [, file, kind] of files) {
    await ask(
      file,
      "",
      kind === "js" ? "an empty page" : "a page of bare text",
    );
  }
  await ask(
    `/status-page-api/overview/${pageId}`,
    "Checkout",
    "a page that does not say what is up",
  );
  await ask(
    `/status-page-api/master-page/${pageId}`,
    "Shop status",
    "a page without its name",
  );

  return wrong;
};

// Opens the page every `every` milliseconds until `isOver`: { at, wrong } for each time.
const watch = async ({ server, pageId, every, isOver }) => {
  const visits = [];
  while (!isOver()) {
    const at = Date.now();
    visits.push(
      visit(server, pageId).then((wrong) => {
        return { at, wrong };
      }),
    );
    await sleep(every);
  }

  return Promise.all(visits);
};

const timeOf = (moment) => {
  return new Date(moment).toISOString().slice(11, 23);
};

/*
 * For how many seconds the page was `away` altogether, each time from a visit
 * that failed to the next one that did not, and a line about each time. It is
 * away for ever when the last visit failed, or there was none.
 */
const awayOf = (visits) => {
  const lines = [];
  let away = visits.length > 0 ? 0 : Infinity;
  let failed = null;
  for (const { at, wrong } of visits) {
    if (wrong.length > 0) {
      failed = failed || { at, wrong };
    } else if (failed) {
      const seconds = (at - failed.at) / 1000;
      away += seconds;
      lines.push(
        `From ${timeOf(failed.at)} to ${timeOf(at)}, for ${seconds.toFixed(1)} seconds, a visitor saw ${failed.wrong.join(", ")}.`,
      );
      failed = null;
    }
  }
  if (failed) {
    away = Infinity;
    lines.push(
      `Since ${timeOf(failed.at)} a visitor sees ${failed.wrong.join(", ")}.`,
    );
  }

  return { away, lines };
};

module.exports = { awayOf, visit, watch };

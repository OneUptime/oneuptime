"use strict";

/*
 * Unit tests for Scripts/I18n/DocsEnglish.js: which sentences, table
 * headings, labels and captions of a translated docs page are found in
 * English, and which texts are the same in both languages for a good reason.
 *
 * Run: node --test Scripts/I18n/Tests/
 */

const { describe, test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const { STAYS_ENGLISH, sentencesLeftInEnglish } = require("../DocsEnglish");

const ENGLISH_CONTENT = path.resolve(
  __dirname,
  "../../../packages/App/FeatureSet/Docs/Content/en",
);

// What is found on a page of one line, or of the lines given.
function foundIn(english, translated) {
  return sentencesLeftInEnglish(english, translated).map(({ sentence }) => {
    return sentence;
  });
}

function diagram(...lines) {
  return ["```mermaid", ...lines, "```"].join("\n");
}

describe("a sentence left in English", () => {
  const FOUND = [
    [
      "a whole line",
      "The agent reads the file every minute.",
      "The agent reads the file every minute.",
      ["The agent reads the file every minute"],
    ],
    [
      "a line with commas, and a name in capitals",
      "- As a member, who may not set up paging, you own the Website monitor.",
      "- As a member, who may not set up paging, you own the Website monitor.",
      ["As a member, who may not set up paging, you own the Website monitor"],
    ],
    [
      "the last sentence of a line that is translated otherwise",
      "Turn it on in the settings. It takes effect at the next restart.",
      "Schalten Sie es in den Einstellungen ein. It takes effect at the next restart.",
      ["It takes effect at the next restart"],
    ],
    [
      "the sentence between two translated ones",
      "Open the page. Your key is shown only once. Copy it.",
      "Ouvrez la page. Your key is shown only once. Copiez-la.",
      ["Your key is shown only once"],
    ],
    [
      "one beside a sentence that ends with the mark of its own script",
      "Open the page. Your key is shown only once.",
      "ページを開きます。Your key is shown only once.",
      ["Your key is shown only once"],
    ],
    [
      "one with a name in it that is translated",
      "Choose **Monitors** in the menu that opens on the left.",
      "Choose **Überwachungen** in the menu that opens on the left.",
      ["Choose … in the menu that opens on the left"],
    ],
    [
      "one with quotation marks and code of the translation",
      'It says "No data" when `up` is 0 for a minute.',
      "It says „Keine Daten“ when `up` is 0 for a minute.",
      ["It says … when … is 0 for a minute"],
    ],
    [
      "one with a link whose address follows the translated heading",
      "Read [how it is set up](/docs/a#how-it-works) before you start.",
      "Read [how it is set up](/docs/a#so-geht-es) before you start.",
      ["Read how it is set up before you start"],
    ],
    [
      "a paragraph's lead in bold",
      "**Bytes are counted as they are stored.** A budget counts them too.",
      "**Bytes are counted as they are stored.** Ein Budget zählt sie auch.",
      ["Bytes are counted as they are stored"],
    ],
    [
      "one cell of a table's row",
      "| Slow Operations | At 0 or when the check clears | Warning |",
      "| Slow Operations | At 0 or when the check clears | Warnung |",
      ["At 0 or when the check clears"],
    ],
    [
      "what stands after a dash",
      "The first step — the one that is run on the server.",
      "Der erste Schritt — the one that is run on the server.",
      ["the one that is run on the server"],
    ],
    [
      "a heading",
      "## What the agent sends to your server",
      "## What the agent sends to your server",
      ["What the agent sends to your server"],
    ],
    [
      "a list item's",
      "- The files that are written each day",
      "- The files that are written each day",
      ["The files that are written each day"],
    ],
    [
      "a note's",
      "> [!NOTE] This is only for servers of your own.",
      "> [!NOTE] This is only for servers of your own.",
      ["This is only for servers of your own"],
    ],
    [
      "the few words around a name in bold",
      "- Form **On Submit** webhooks",
      "- Form **On Submit** webhooks",
      ["Form … webhooks"],
    ],
    [
      "the word that joins two names, in a table's row",
      "| `AWS/ApiGateway` | `ApiId` (without `ApiName`) | PaaS |",
      "| `AWS/ApiGateway` | `ApiId` (without `ApiName`) | PaaS |",
      ["… (without …"],
    ],
    [
      "the word that names a second place",
      "| `DATABASE_PASSWORD` | `postgresql.password`, or `external.password` |",
      "| `DATABASE_PASSWORD` | `postgresql.password`, or `external.password` |",
      ["…, or …"],
    ],
  ];
  for (const [what, english, translated, expected] of FOUND) {
    test(`is found: ${what}`, () => {
      assert.deepEqual(foundIn(english, translated), expected);
    });
  }

  const NOT_FOUND = [
    [
      "a translated line",
      "The agent reads the file every minute.",
      "Der Agent liest die Datei jede Minute.",
    ],
    [
      "a name in bold",
      "Choose **Not an issue for us, and why it is not**.",
      "Wählen Sie **Not an issue for us, and why it is not**.",
    ],
    [
      "what a product says, in quotation marks",
      'The log says "the file is not in the folder".',
      'Im Protokoll steht "the file is not in the folder".',
    ],
    [
      "what a product says, in italics",
      "The log says _the file is not in the folder_.",
      "Im Protokoll steht _the file is not in the folder_.",
    ],
    [
      "code",
      "Run `echo this is one of the files`.",
      "Führen Sie `echo this is one of the files` aus.",
    ],
    [
      "the title of a page elsewhere",
      "See [How to set up an agent for your server](https://example.com/a).",
      "Siehe [How to set up an agent for your server](https://example.com/a).",
    ],
    [
      "a name with capitals",
      "Waiting for Details from You",
      "Waiting for Details from You",
    ],
    [
      "a few words that two languages share",
      "Monitor online in Kubernetes",
      "Monitor online in Kubernetes",
    ],
    [
      "a word that joins two names in the other language as well",
      "- `Database Is Online` is `false`.",
      "- `Database Is Online` is `false`.",
    ],
    [
      "the example under a field's name",
      "- **Name:** SD-WAN gateway latency",
      "- **Name:** SD-WAN gateway latency",
    ],
    [
      "a program beside a name in bold",
      "| **NATS** | prometheus-nats-exporter | `nats_core_mem_bytes` |",
      "| **NATS** | prometheus-nats-exporter | `nats_core_mem_bytes` |",
    ],
    [
      "a name alone",
      "- **Custom JavaScript**, `API`",
      "- **Custom JavaScript**, `API`",
    ],
    [
      "the few words around a name that are translated",
      "- Form **On Submit** webhooks",
      "- Webhooks auf der Seite **On Submit**",
    ],
  ];
  for (const [what, english, translated] of NOT_FOUND) {
    test(`is not found: ${what}`, () => {
      assert.deepEqual(foundIn(english, translated), []);
    });
  }

  test("is named with its line on the translated page", () => {
    const english = [
      "# Agent",
      "",
      "The agent reads the file every minute.",
      "",
      "Restart it. It is as fast as it was before.",
    ].join("\n");
    const translated = [
      "# Agent",
      "",
      "Der Agent liest die Datei jede Minute.",
      "",
      "Starten Sie ihn neu. It is as fast as it was before.",
    ].join("\n");
    assert.deepEqual(sentencesLeftInEnglish(english, translated), [
      { line: 5, sentence: "It is as fast as it was before" },
    ]);
  });

  test("is found on a page whose English wraps a paragraph over several lines", () => {
    const english = [
      "# Upgrade",
      "",
      "Take a backup first. The new version",
      "cannot be taken back once it is started.",
      "",
      "Then start it.",
    ].join("\n");
    const translated = [
      "# Aktualisieren",
      "",
      "Sichern Sie zuerst. The new version cannot be taken back once it is started.",
      "",
      "Dann starten Sie sie.",
    ].join("\n");
    assert.deepEqual(sentencesLeftInEnglish(english, translated), [
      {
        line: 3,
        sentence: "The new version cannot be taken back once it is started",
      },
    ]);
  });

  test("is left alone below the line a generator writes the page from", () => {
    const line = "This is what the setting does on your server.";
    const page = [line, "", line].join("\n");
    assert.deepEqual(
      sentencesLeftInEnglish(page, page, 3).map((found) => {
        return found.line;
      }),
      [1],
    );
    assert.equal(sentencesLeftInEnglish(page, page).length, 2);
  });
});

describe("a code sample", () => {
  test("keeps its code in English, comments and all", () => {
    const sample = [
      "```bash",
      "# This is where the agent is started from.",
      'echo "The agent is up: it reads the file every minute"',
      "```",
    ].join("\n");
    assert.deepEqual(foundIn(sample, sample), []);
  });

  const CAPTIONS = [
    ["Example configuration", ["Example configuration"]],
    ["fluentd.conf on this host", ["… on this host"]],
    ["The answer", ["The answer"]],
    ["Request body", ["Request body"]],
  ];
  for (const [caption, expected] of CAPTIONS) {
    test(`is found with the caption "${caption}" of its English page`, () => {
      const sample = `\`\`\`yaml title="${caption}"\na: 1\n\`\`\``;
      assert.deepEqual(foundIn(sample, sample), expected);
      assert.deepEqual(
        foundIn(sample, sample.replace(caption, "Die Antwort")),
        [],
      );
    });
  }

  for (const caption of [
    "values.yaml",
    ".env",
    "docker-compose.override.yml",
    "/etc/fluent/fluentd.conf",
    "templates/config-map.yaml",
    "Request Headers",
    "Dockerfile",
    "Query DSL",
  ]) {
    test(`may be called "${caption}" in every language`, () => {
      const sample = `\`\`\`yaml title="${caption}"\na: 1\n\`\`\``;
      assert.deepEqual(foundIn(sample, sample), []);
    });
  }
});

describe("a diagram", () => {
  const FOUND = [
    ["a box", 'A["The agent<br/>reads the file"]', "The agent reads the file"],
    ["an arrow in quotation marks", 'A -->|"every minute"| B', "every minute"],
    ["an arrow without them", "A -->|every minute| B", "every minute"],
    ["a message", "A->>B: Sends what it has read", "Sends what it has read"],
    ["a side", "participant A as Your agent", "Your agent"],
    ["a state", "[*] --> Open: A check fails", "A check fails"],
  ];
  for (const [what, line, expected] of FOUND) {
    test(`is found with ${what} in English`, () => {
      const page = diagram("flowchart TB", `    ${line}`);
      assert.deepEqual(sentencesLeftInEnglish(page, page), [
        { line: 3, sentence: expected },
      ]);
    });
  }

  test("is found with its caption in English", () => {
    const page = '```mermaid title="From a cloud to an incident"\n```';
    assert.deepEqual(foundIn(page, page), ["From a cloud to an incident"]);
  });

  test("is found by the one label that was left", () => {
    assert.deepEqual(
      foundIn(
        diagram('A["Your agent"] -->|"every minute"| B["The server"]'),
        diagram('A["Ihr Agent"] -->|"every minute"| B["Der Server"]'),
      ),
      ["every minute"],
    );
  });

  test("may have names, paths and words that two languages share", () => {
    const page = diagram(
      "flowchart TB",
      '    A["Monitor online"] --> B["OpenTelemetry<br/>Collector"]',
      '    B -->|"POST /api/logs"| C["Webhook"]',
      '    C --> D["notification.time_to_send"]',
      "    style A fill:#fff",
    );
    assert.deepEqual(foundIn(page, page), []);
  });

  test("ends with its fence, and the page goes on after it", () => {
    const page = [
      diagram('A["Webhook"]'),
      "```text",
      "A as the first of them",
      "```",
      "Your key is shown only once.",
    ].join("\n");
    assert.deepEqual(sentencesLeftInEnglish(page, page), [
      { line: 7, sentence: "Your key is shown only once" },
    ]);
  });
});

describe("a table", () => {
  function table(headings, ...rows) {
    return [headings, "| --- | :---: |", ...rows].join("\n");
  }

  test("is found with a heading in English, however short", () => {
    assert.deepEqual(
      sentencesLeftInEnglish(
        table("| Shell | Line to add |", "| Bash | `source a.sh` |"),
        table("| Shell | Line to add |", "| Bash | `source a.sh` |"),
      ),
      [{ line: 1, sentence: "Line to add" }],
    );
  });

  test("is found with the one heading that was left", () => {
    assert.deepEqual(
      foundIn(
        table("| A change needs | What to do |"),
        table("| A change needs | Was zu tun ist |"),
      ),
      ["A change needs"],
    );
  });

  test("may be headed by names, and by words that two languages share", () => {
    for (const headings of [
      "| Shell | Cloud |",
      "| In incident.io | In OneUptime |",
      "| Monitor online | SDK direct |",
    ]) {
      assert.deepEqual(foundIn(table(headings), table(headings)), []);
    }
  });

  test("has short names in its rows, which are not read as headings are", () => {
    const page = table("| Name | Status |", "| Copy to clipboard | on |");
    assert.deepEqual(foundIn(page, page), []);
  });
});

describe("the list of what stays English", () => {
  test("names pages that exist, once each, and says why", () => {
    const pages = STAYS_ENGLISH.map(({ page }) => {
      return page;
    });
    assert.deepEqual(pages, [...new Set(pages)].sort());
    for (const { page, sentences, why } of STAYS_ENGLISH) {
      assert.ok(fs.existsSync(path.join(ENGLISH_CONTENT, page)), page);
      assert.ok(sentences instanceof RegExp && !sentences.global, page);
      assert.match(why, /^\S+ .{12,}[^.]$/, page);
    }
  });

  test("lets through only what its English page says", () => {
    for (const { page, sentences } of STAYS_ENGLISH) {
      const english = fs.readFileSync(path.join(ENGLISH_CONTENT, page), "utf8");
      const said = foundIn(english, english);
      assert.ok(
        said.some((sentence) => {
          return sentences.test(sentence);
        }),
        page,
      );
      // An entry is for some sentences, never for a page.
      assert.ok(
        said.some((sentence) => {
          return !sentences.test(sentence);
        }),
        page,
      );
    }
  });
});

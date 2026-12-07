/*
 * MonitorTemplateUtil pulls the native isolated-vm addon in through VMAPI.
 * Nothing here runs the sandbox, and the prebuilt binary cannot always load
 * in the test environment.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import Monitor from "../../../../Models/DatabaseModels/Monitor";
import DataToProcess from "../../../../Server/Utils/Monitor/DataToProcess";
import MonitorRecordText, {
  MaxRecordTitleLength,
} from "../../../../Server/Utils/Monitor/MonitorRecordText";
import MonitorTemplateUtil, {
  MaxEmailValueLengthInTitle,
} from "../../../../Server/Utils/Monitor/MonitorTemplateUtil";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import { JSONObject } from "../../../../Types/JSON";
import ExceptionMonitorResponse from "../../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import { ExceptionTemplateItem } from "../../../../Types/Monitor/ExceptionMonitor/ExceptionTemplateVariables";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import FeedMarkdown from "../../../../Utils/Markdown/FeedMarkdown";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * The Exceptions branch of buildTemplateStorageMap (#12517): {{exceptionCount}}
 * and {{exceptions}}, the title map that keeps each exception's texts to one
 * bounded line, the description map that places them as text - and the cap
 * that keeps any title within the 500 characters its column holds, so a
 * template that loops over several values still opens its record.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12517000-1111-4111-8111-111111111111",
);
const URL_OF_FIRST: string =
  "https://oneuptime.example.com/dashboard/12517000-1111-4111-8111-111111111111/exceptions/12517000-aaaa-4aaa-8aaa-000000000001";

const CHECK: ExceptionMonitorResponse = {
  projectId: PROJECT_ID,
  monitorId: ObjectID.generate(),
  exceptionCount: 42,
  exceptionQuery: {},
  newExceptionCount: 1,
};

function item(
  overrides: Partial<ExceptionTemplateItem> = {},
): ExceptionTemplateItem {
  return {
    type: "TypeError",
    message: "Cannot read properties of undefined (reading 'id')",
    stackTrace:
      "TypeError: Cannot read properties of undefined (reading 'id')\n    at Cart.total (/app/src/cart.js:42:17)\n    at <anonymous>",
    serviceName: "checkout-api",
    environment: "production",
    occurrenceCount: 17,
    url: URL_OF_FIRST,
    ...overrides,
  };
}

function monitor(): Monitor {
  const model: Monitor = new Monitor();
  model._id = "12517000-5555-4555-8555-555555555555";
  model.name = "Checkout exceptions";
  model.monitorType = MonitorType.Exceptions;
  return model;
}

function storageMap(
  exceptions: Array<ExceptionTemplateItem> | undefined,
  check: unknown = CHECK,
): JSONObject {
  return MonitorTemplateUtil.buildTemplateStorageMap({
    monitorType: MonitorType.Exceptions,
    dataToProcess: check as DataToProcess,
    monitor: monitor(),
    exceptions: exceptions as Array<JSONObject> | undefined,
  });
}

function title(template: string, map: JSONObject): string {
  return MonitorRecordText.render({
    titleTemplate: template,
    descriptionTemplate: "",
    monitorType: MonitorType.Exceptions,
    storageMap: map,
  }).title;
}

function description(template: string, map: JSONObject): string {
  return MonitorRecordText.render({
    titleTemplate: "",
    descriptionTemplate: template,
    monitorType: MonitorType.Exceptions,
    storageMap: map,
  }).description;
}

describe("an Exceptions monitor's variables", () => {
  test("exceptionCount is what the check counted, and exceptions what the record is about", () => {
    const map: JSONObject = storageMap([item()]);

    expect(map["exceptionCount"]).toBe(42);
    expect(map["exceptions"]).toEqual([item()]);
    expect(map["monitorName"]).toBe("Checkout exceptions");
  });

  test("exceptions is an empty list when there are none, and a count that is no number is left out", () => {
    const map: JSONObject = storageMap(undefined, {
      ...CHECK,
      exceptionCount: undefined,
    });

    expect(map["exceptions"]).toEqual([]);
    expect("exceptionCount" in map).toBe(false);
  });

  test("no other monitor type has them", () => {
    for (const monitorType of [
      MonitorType.Logs,
      MonitorType.Traces,
      MonitorType.Metrics,
      MonitorType.API,
    ]) {
      const map: JSONObject = MonitorTemplateUtil.buildTemplateStorageMap({
        monitorType,
        dataToProcess: CHECK as unknown as DataToProcess,
        exceptions: [item() as unknown as JSONObject],
      });

      expect({ monitorType, keys: Object.keys(map) }).toEqual({
        monitorType,
        keys: expect.not.arrayContaining(["exceptions", "exceptionCount"]),
      });
    }
  });

  test("a title reads the first exception by its position, and the last with [last]", () => {
    const map: JSONObject = storageMap([
      item(),
      item({ type: "TimeoutError", serviceName: "billing-worker" }),
    ]);

    expect(
      title(
        "{{exceptions[0].type}} in {{exceptions[0].serviceName}}: {{exceptions[0].message}}",
        map,
      ),
    ).toBe(
      "TypeError in checkout-api: Cannot read properties of undefined (reading 'id')",
    );
    expect(title("{{exceptions.0.environment}}", map)).toBe("production");
    expect(title("{{exceptions[last].serviceName}}", map)).toBe(
      "billing-worker",
    );
    expect(title("{{exceptionCount}} exceptions in {{monitorName}}", map)).toBe(
      "42 exceptions in Checkout exceptions",
    );
  });

  test("a description loops over every exception, with the monitor's variables beside each", () => {
    const map: JSONObject = storageMap([
      item(),
      item({
        type: "TimeoutError",
        message: "upstream timed out",
        serviceName: "billing-worker",
        occurrenceCount: 3,
        url: `${URL_OF_FIRST.slice(0, -1)}2`,
      }),
    ]);

    expect(
      description(
        "{{#each exceptions}}\n- {{@index}}: {{type}} in {{serviceName}} ({{monitorName}}), {{occurrenceCount}} times: {{url}}\n{{/each}}",
        map,
      ),
    ).toBe(
      [
        "",
        `- 0: TypeError in checkout-api (Checkout exceptions), 17 times: ${URL_OF_FIRST}`,
        "",
        `- 1: TimeoutError in billing-worker (Checkout exceptions), 3 times: ${URL_OF_FIRST.slice(0, -1)}2`,
        "",
      ].join("\n"),
    );
  });

  test("with no exceptions, a loop writes nothing and a position is left as written", () => {
    const map: JSONObject = storageMap([]);

    expect(
      description("Seen:{{#each exceptions}} {{type}}{{/each}}", map),
    ).toBe("Seen:");
    expect(title("New: {{exceptions[0].type}}", map)).toBe(
      "New: {{exceptions[0].type}}",
    );
  });
});

describe("in a title", () => {
  test("each text is one line of at most 150 characters, the link whole", () => {
    const longMessage: string = `Request failed:\n${"connection reset by peer; ".repeat(20)}`;
    const longUrl: string = `${URL_OF_FIRST}?${"x".repeat(200)}`;
    const map: JSONObject = storageMap([
      item({ message: longMessage, url: longUrl }),
    ]);

    const message: string = title("{{exceptions[0].message}}", map);

    expect(message.length).toBe(MaxEmailValueLengthInTitle);
    expect(
      message.startsWith("Request failed: connection reset by peer;"),
    ).toBe(true);
    expect(message.endsWith("...")).toBe(true);
    expect(message).not.toContain("\n");

    expect(title("{{exceptions[0].stackTrace}}", map)).toBe(
      "TypeError: Cannot read properties of undefined (reading 'id') at Cart.total (/app/src/cart.js:42:17) at <anonymous>",
    );
    expect(title("{{exceptions[0].url}}", map)).toBe(longUrl);
    expect(title("{{exceptions[0].occurrenceCount}}", map)).toBe("17");
  });

  test("the description gets every text whole", () => {
    const longMessage: string = `Request failed:\n${"connection reset by peer; ".repeat(20)}`;
    const map: JSONObject = storageMap([item({ message: longMessage })]);

    expect(
      FeedMarkdown.withoutInvisibleBreaks(
        description("{{exceptions[0].message}}", map),
      ),
    ).toBe(longMessage);
  });

  test("the storage map itself is left as it was", () => {
    const map: JSONObject = storageMap([
      item({ message: `a\n${"b".repeat(400)}` }),
    ]);

    title("{{exceptions[0].message}}", map);

    expect((map["exceptions"] as Array<JSONObject>)[0]!["message"]).toBe(
      `a\n${"b".repeat(400)}`,
    );
  });

  test("a loop over five exceptions still makes a title its record can keep", () => {
    const map: JSONObject = storageMap(
      Array.from({ length: 5 }, (_: unknown, index: number) => {
        return item({ message: `${index}: ${"x".repeat(300)}` });
      }),
    );

    const looped: string = title(
      "{{#each exceptions}}[{{type}}: {{message}}] {{/each}}",
      map,
    );

    expect(looped.length).toBe(MaxRecordTitleLength);
    expect(looped.endsWith("...")).toBe(true);
    expect(looped.startsWith("[TypeError: 0: xxx")).toBe(true);
  });
});

describe("in a description", () => {
  test("what an exception says is placed as text: no mention, link, image or HTML acts", () => {
    const map: JSONObject = storageMap([
      item({
        message:
          "<!channel> **pwned** [click](https://attacker.example) ![x](https://attacker.example/x.png) <img src=x onerror=alert(1)>",
      }),
    ]);

    const placed: string = description(
      "Message: {{exceptions[0].message}}",
      map,
    );

    expect(placed).not.toContain("<!channel>");
    expect(placed).not.toContain("](https://attacker.example)");
    expect(placed).not.toContain("<img");
    // It still reads exactly as the exception said it.
    expect(FeedMarkdown.withoutInvisibleBreaks(placed)).toBe(
      "Message: <!channel> **pwned** [click](https://attacker.example) ![x](https://attacker.example/x.png) <img src=x onerror=alert(1)>",
    );
  });

  test("the link to the exception's page stays a working address, bare or in the template's own link", () => {
    const map: JSONObject = storageMap([item()]);

    expect(description("{{exceptions[0].url}}", map)).toBe(URL_OF_FIRST);
    expect(description("[Open in OneUptime]({{exceptions[0].url}})", map)).toBe(
      `[Open in OneUptime](${URL_OF_FIRST})`,
    );
  });

  test("a stack trace in the template's code block keeps its lines", () => {
    const map: JSONObject = storageMap([item()]);

    expect(
      FeedMarkdown.withoutInvisibleBreaks(
        description("```\n{{exceptions[0].stackTrace}}\n```", map),
      ),
    ).toBe(`\`\`\`\n${item().stackTrace}\n\`\`\``);
  });
});

describe("a record's title", () => {
  test("is kept as rendered up to the 500 characters its column holds", () => {
    expect(MaxRecordTitleLength).toBe(ColumnLength.LongText);
    expect(MonitorRecordText.toKeptTitle("x".repeat(500))).toBe(
      "x".repeat(500),
    );
  });

  test("is cut to 500 characters, ending in ..., when it runs longer", () => {
    const kept: string = MonitorRecordText.toKeptTitle(`${"y".repeat(600)}`);

    expect(kept).toBe(`${"y".repeat(497)}...`);
  });

  test("never ends on half of an emoji", () => {
    const kept: string = MonitorRecordText.toKeptTitle(
      `${"y".repeat(496)}😀${"z".repeat(100)}`,
    );

    expect(kept).toBe(`${"y".repeat(496)}...`);
    expect(kept.length).toBe(499);
  });

  test("of any monitor type: a long title is cut, not refused", () => {
    const rendered: string = MonitorRecordText.render({
      titleTemplate: "{{responseBody}}",
      descriptionTemplate: "",
      monitorType: MonitorType.API,
      storageMap: { responseBody: "z".repeat(2000) },
    }).title;

    expect(rendered.length).toBe(MaxRecordTitleLength);
  });
});

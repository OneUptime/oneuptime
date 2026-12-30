import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import Port from "Common/Types/Port";
import {
  REQUIRE_LDAP_ANSWER_COPY,
  isLdapAnswerOffered,
} from "../../../FeatureSet/Dashboard/src/Utils/Form/Monitor/MonitorDestinationFieldCopy";
import { DOCS_LANGUAGES, readPage } from "./DocsContentSupport";
import { drawnDashboardLabel } from "./DocsDashboardLabels";

/*
 * What the docs say of a Port monitor that requires an LDAP answer (#14359),
 * held in every language to the form that offers it, the probe that asks and
 * the Terraform provider that sets it.
 */

const REPOSITORY: string = path.resolve(__dirname, "../../../../..");

const PORT_IN_CODE: RegExp = /`(\d+)`/g;
const BOLD: RegExp = /\*\*([^*]+)\*\*/g;

function source(file: string): string {
  return fs.readFileSync(path.join(REPOSITORY, file), "utf8");
}

function found(text: string, pattern: RegExp): Array<string> {
  return Array.from(text.matchAll(pattern)).map(
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
}

function linesOf(language: string, page: string): Array<string> {
  return readPage(language, page).split("\n");
}

// The one line that starts so, by its place.
function placeOf(lines: Array<string>, start: string): number {
  const places: Array<number> = lines.flatMap(
    (line: string, place: number): Array<number> => {
      return line.startsWith(start) ? [place] : [];
    },
  );

  expect([start, places.length]).toEqual([start, 1]);

  return places[0]!;
}

const STEP: MonitorStep = new MonitorStep();

const OFFERED_PORTS: Array<string> = Array.from(
  { length: 65536 },
  (_: unknown, port: number): number => {
    return port;
  },
)
  .filter((port: number): boolean => {
    return isLdapAnswerOffered(STEP.setPort(new Port(port)));
  })
  .map(String);

const TLS_PORTS: Array<string> = source(
  "rust/crates/ou-probe/src/monitors/directory.rs",
)
  .match(/^const TLS_PORTS: \[u16; \d+\] = \[(.+)\];$/m)![1]!
  .split(", ");

// The section on directory servers stands at the same lines in every language.
const ENGLISH: Array<string> = linesOf("en", "monitor/port-monitor");
const SECTION_START: number = placeOf(ENGLISH, "## Directory servers");
const SECTION_END: number = placeOf(ENGLISH, "## Connection timing");

describe.each(DOCS_LANGUAGES)(
  "the LDAP answer in the %s docs",
  (language: string) => {
    const page: Array<string> = linesOf(language, "monitor/port-monitor");
    const title: string = drawnDashboardLabel(
      language,
      REQUIRE_LDAP_ANSWER_COPY.title,
    );

    test("is a field of the form, by the name it has there and for the ports it shows for", () => {
      const place: number = placeOf(page, `| **${title}** |`);

      expect(found(page[place]!, PORT_IN_CODE)).toEqual(OFFERED_PORTS);
      // Under the port, as in the form.
      expect(page[place - 1]).toContain("`65535`");
    });

    test("has a section that names the fields as the page's tables do", () => {
      expect(page[SECTION_START]).toMatch(/^## /);
      expect(page[SECTION_END]).toMatch(/^## /);

      const section: string = page.slice(SECTION_START, SECTION_END).join("\n");
      const names: Array<string> = found(section, BOLD);

      expect(names).toHaveLength(3);
      expect(names[0]).toBe(title);

      for (const name of names) {
        placeOf(page, `| **${name}**`);
      }

      for (const port of OFFERED_PORTS) {
        expect(section).toContain(`\`${port}\``);
      }
    });

    test("says which ports the probe asks over TLS, and from which version on", () => {
      const paragraph: string = page
        .slice(SECTION_START, SECTION_END)
        .find((line: string): boolean => {
          return line.includes("TLS 1.2");
        })!;

      expect(found(paragraph, PORT_IN_CODE)).toEqual(TLS_PORTS);
    });

    test("is an attribute of the Terraform provider, after the port", () => {
      const steps: Array<string> = linesOf(language, "terraform/monitor-steps");
      const place: number = placeOf(steps, "| `require_ldap_answer` | bool |");

      expect(steps[place - 1]).toMatch(/^\| `port` \| /);
    });

    test("is what an older probe cannot ask for, on the page on custom probes", () => {
      const place: number = placeOf(
        linesOf("en", "probe/custom-probe"),
        "The probe's page shows the release it runs",
      );

      expect(linesOf(language, "probe/custom-probe")[place]).toContain("LDAP");
    });
  },
);

test("the Terraform provider has the attribute that the docs name", () => {
  expect(
    source("Scripts/TerraformProvider/StaticFiles/monitorsteps.go"),
  ).toContain('"require_ldap_answer": schema.BoolAttribute{');
});

import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_ACTION_WORDS,
  InstallationHealthActionKind,
} from "../../../Types/InstallationHealth/InstallationHealthActions";
import HostChecksUtil, {
  HostChecksSource,
} from "../../../Types/InstallationHealth/HostChecks";
import { fillTemplate } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST SERVER'S ONEUPTIME HEALTH ANSWER READS WHOLE ON THE PAGE (#14399).
 *
 * rust/crates/ou-admin/tests/fixtures/health_answer.json is an answer of
 * every kind of finding the Rust server words, written by ou-admin's own
 * test from the structs it answers with. The Admin Dashboard reads an
 * answer with InstallationHealthUtil.parseAnswer, which leaves out a
 * finding without its title and words, and a check that could not run
 * without its check, title and words: here every finding and every such
 * check of that answer is read back, in the catalogue's words.
 */

const ANSWER_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-admin/tests/fixtures/health_answer.json",
);

// A placeholder left unfilled.
const UNFILLED_PLACEHOLDER: RegExp = /\{\{/;

type RawAnswer = {
  findings: Array<Record<string, unknown>>;
  hostChecks?: unknown;
  unchecked: Array<Record<string, unknown>>;
  checked: Array<string>;
  version: { current: string };
  installKind: string;
};

const readRaw: () => RawAnswer = (): RawAnswer => {
  return JSON.parse(fs.readFileSync(ANSWER_FILE, "utf8")) as RawAnswer;
};

describe("the Rust server's OneUptime Health answer", () => {
  test("the Admin Dashboard reads every finding and every check that did not run", () => {
    const raw: RawAnswer = readRaw();
    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(raw);

    expect(answer).not.toBeNull();
    expect(answer?.findings.length).toBe(raw.findings.length);
    expect(answer?.unchecked?.length).toBe(raw.unchecked.length);
    expect(answer?.version.current).toBe(raw.version.current);
    expect(answer?.products).not.toBeNull();
    expect(answer?.installKind).toBe(raw.installKind);

    for (const check of raw.checked) {
      expect(Object.values(InstallationHealthCheck)).toContain(check);
    }
  });

  test("the card reads each report of the scheduled doctors the server says", () => {
    const raw: RawAnswer = readRaw();
    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(raw);

    expect(answer?.hostChecks).toEqual([
      {
        source: HostChecksSource.Host,
        receivedAt: "2026-12-16T08:45:00.000Z",
        everyMinutes: 15,
        isOverdue: true,
        // The check it could not make, with why and the fix (#22232).
        skippedChecks: [
          {
            name: "disk-space",
            title: "df could not run, so how full the disk is was not checked.",
            fix: "Run df -h on the server: it says why.",
          },
        ],
      },
    ]);
    expect(HostChecksUtil.readLines(raw.hostChecks)).toEqual(
      answer?.hostChecks,
    );
    // A page of a release before 19.1 reads its name, as it always did.
    expect(raw.hostChecks).toMatchObject([{ skipped: ["disk-space"] }]);
    // Each kind the doctor found is the doctor's own, under its source.
    expect(
      answer?.findings
        .map((finding: InstallationHealthFinding): string => {
          return finding.id;
        })
        .filter((id: string): boolean => {
          return HostChecksUtil.sourceOfFindingId(id) !== null;
        }),
    ).toEqual(["host-checks-overdue", "host-check-container-restarting"]);
  });

  test("each finding is in the catalogue's words, filled as the page fills them", () => {
    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(readRaw());

    for (const finding of answer?.findings || []) {
      const id: InstallationHealthFindingId | null =
        InstallationHealthUtil.getCatalogueId(finding.id);

      expect(id).not.toBeNull();
      expect(finding.title).toBe(
        INSTALLATION_HEALTH_WORDS[id as InstallationHealthFindingId].title,
      );
      expect(finding.sentence).toBe(
        fillTemplate(finding.words, finding.values),
      );
      // Every placeholder of its words has a value.
      expect(finding.sentence).not.toMatch(UNFILLED_PLACEHOLDER);
    }
  });

  test("the fix offered under a finding is one the page runs, with its own button", () => {
    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(readRaw());
    const withAction: Array<InstallationHealthFinding> = (
      answer?.findings || []
    ).filter((finding: InstallationHealthFinding): boolean => {
      return Boolean(finding.action);
    });

    expect(withAction.length).toBeGreaterThan(0);

    for (const finding of withAction) {
      const kind: InstallationHealthActionKind = finding.action
        ?.kind as InstallationHealthActionKind;

      expect(Object.values(InstallationHealthActionKind)).toContain(kind);
      expect(finding.action?.label).toBe(
        INSTALLATION_HEALTH_ACTION_WORDS[kind].label,
      );
    }
  });
});

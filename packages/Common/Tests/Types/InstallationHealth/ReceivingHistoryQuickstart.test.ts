import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ReceivingHistoryUtil, {
  NOT_RECEIVING_ONGOING_FIX_ON,
  NOT_RECEIVING_WORDS,
  TELEMETRY_LOST_WORDS,
} from "../../../Types/InstallationHealth/ReceivingHistory";
import { TelemetryIngestLossReason } from "../../../Types/Telemetry/TelemetryIngestLossReason";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * TELEMETRY LOST, AND ONEUPTIME NOT RECEIVING, IN THE STANDALONE
 * QUICKSTART'S OWN WORDS (#13059).
 *
 * The fix of telemetry the queue's Valkey lost names config.env, npm start
 * and the Helm values, both installs' at once. The quickstart has none of
 * them: its Valkey reads VALKEY_APPEND_ONLY from the .env beside
 * compose.quickstart.yml (no, unless it says yes) and keeps its file in
 * the valkey volume, as the full install's does. Telemetry that waited too
 * long, and a time no process takes in data, name workers, replicas, pods
 * and RECEIVES_INGRESS_TRAFFIC: the quickstart's app container works its
 * queues and takes in data itself. So it reads its own words, and every
 * other install reads what it read before.
 */

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

/*
 * What the quickstart has none of: config.env, npm, the full install's
 * compose files, profiles and diagnose.sh, Helm and kubectl, a bare docker
 * compose that does not name its file, and a Helm value's camelCase or
 * dotted path.
 */
const NOT_THE_QUICKSTARTS: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const COMPOSE_QUICKSTART: string = fs.readFileSync(
  path.join(REPOSITORY_ROOT, "compose.quickstart.yml"),
  "utf8",
);

describe("telemetry lost, on the standalone quickstart (#13059)", () => {
  test("the queue's Valkey lost what it held: VALKEY_APPEND_ONLY=yes in the quickstart's .env", () => {
    const fix: string = ReceivingHistoryUtil.getTelemetryLostFix(
      TelemetryIngestLossReason.QueueLost,
      QUICKSTART,
    );

    expect(fix).toBe(
      "Keep Valkey's data across restarts: set VALKEY_APPEND_ONLY=yes in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. If Valkey already keeps its data, read its log (docker compose -f compose.quickstart.yml logs valkey) for a flush or a failover.",
    );
    expect(getTemplatePlaceholders(fix)).toEqual(
      getTemplatePlaceholders(
        TELEMETRY_LOST_WORDS[TelemetryIngestLossReason.QueueLost].fix,
      ),
    );

    // Its Valkey reads it from .env, no unless it says yes, and keeps its file in the valkey volume.
    expect(COMPOSE_QUICKSTART).toContain(
      'VALKEY_APPEND_ONLY: "${VALKEY_APPEND_ONLY:-no}"',
    );
    expect(COMPOSE_QUICKSTART).toContain('--appendonly "$${VALKEY_APPEND_ONLY');
    expect(COMPOSE_QUICKSTART).toContain("- valkey:/data");
  });

  test("telemetry that waited too long: the app container, which works the quickstart's queues, with no replicas to add", () => {
    const fix: string = ReceivingHistoryUtil.getTelemetryLostFix(
      TelemetryIngestLossReason.BodyExpired,
      QUICKSTART,
    );

    expect(fix).toBe(
      "Give the app container, which stores telemetry, more CPU and memory, such as a larger server, and read the reasons under Why jobs failed on the Background Queues page of OneUptime Health.",
    );
    expect(fix).not.toContain("replicas");
    expect(getTemplatePlaceholders(fix)).toEqual(
      getTemplatePlaceholders(
        TELEMETRY_LOST_WORDS[TelemetryIngestLossReason.BodyExpired].fix,
      ),
    );

    // The quickstart runs no worker containers: its app works the queues.
    expect(COMPOSE_QUICKSTART).toMatch(/^ {2}app:$/m);
    expect(COMPOSE_QUICKSTART).not.toMatch(/^ {2}worker:$/m);
  });

  test("every reason's fix names none of config.env, npm, Helm and kubectl, and ends a sentence", () => {
    for (const reason of Object.values(TelemetryIngestLossReason)) {
      const fix: string = ReceivingHistoryUtil.getTelemetryLostFix(
        reason,
        QUICKSTART,
      );

      expect({ reason, named: NOT_THE_QUICKSTARTS.exec(fix)?.[0] }).toEqual({
        reason,
        named: undefined,
      });
      expect(getTemplatePlaceholders(fix)).toEqual([]);
      expect(fix.endsWith(".")).toBe(true);
    }
  });

  test("a reason whose steps differ by install has the quickstart's own words, and only the quickstart's", () => {
    for (const reason of Object.values(TelemetryIngestLossReason)) {
      const words: { fix: string; fixOn?: unknown } =
        TELEMETRY_LOST_WORDS[reason];

      if (!words.fixOn) {
        continue;
      }

      expect(Object.keys(words.fixOn)).toEqual([QUICKSTART]);
      expect(
        ReceivingHistoryUtil.getTelemetryLostFix(reason, QUICKSTART),
      ).not.toBe(words.fix);
    }

    expect(
      TELEMETRY_LOST_WORDS[TelemetryIngestLossReason.QueueLost].fixOn,
    ).toBeDefined();
    expect(
      TELEMETRY_LOST_WORDS[TelemetryIngestLossReason.BodyExpired].fixOn,
    ).toBeDefined();
  });
});

describe("OneUptime still not receiving while every datastore answers, on the standalone quickstart (#13059)", () => {
  test("the app container takes in data: docker compose -f compose.quickstart.yml ps and logs app", () => {
    const fix: string = ReceivingHistoryUtil.getNotReceivingFix(QUICKSTART);

    expect(fix).toBe(
      "Check that the app container, which takes in data, is running (docker compose -f compose.quickstart.yml ps), and read its log (docker compose -f compose.quickstart.yml logs app).",
    );
    expect(fix).toBe(NOT_RECEIVING_ONGOING_FIX_ON[QUICKSTART]);
    expect(Object.keys(NOT_RECEIVING_ONGOING_FIX_ON)).toEqual([QUICKSTART]);
    expect({ named: NOT_THE_QUICKSTARTS.exec(fix)?.[0] }).toEqual({
      named: undefined,
    });
    expect(getTemplatePlaceholders(fix)).toEqual(
      getTemplatePlaceholders(NOT_RECEIVING_WORDS.ongoingFix),
    );

    // Its app takes in data, and the quickstart sets no RECEIVES_INGRESS_TRAFFIC for a process that does not.
    expect(COMPOSE_QUICKSTART).toMatch(/^ {2}app:$/m);
    expect(COMPOSE_QUICKSTART).not.toContain("RECEIVES_INGRESS_TRAFFIC");
  });

  test("Docker Compose, Kubernetes, a server that cannot tell and a caller that does not say: the containers or pods of every install", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      null,
      undefined,
    ]) {
      expect({
        installKind,
        fix: ReceivingHistoryUtil.getNotReceivingFix(installKind),
      }).toEqual({ installKind, fix: NOT_RECEIVING_WORDS.ongoingFix });
    }

    expect(ReceivingHistoryUtil.getNotReceivingFix()).toBe(
      "Check that the containers or pods that take in data are running, and read their log. A process with RECEIVES_INGRESS_TRAFFIC=false does not count.",
    );
  });
});

describe("the other installs read what they read before", () => {
  test("Docker Compose, Kubernetes, a server that cannot tell and a caller that does not say: the words for every install", () => {
    for (const reason of Object.values(TelemetryIngestLossReason)) {
      for (const installKind of [
        ServerInstallKind.DockerCompose,
        ServerInstallKind.Kubernetes,
        ServerInstallKind.Unknown,
        null,
        undefined,
      ]) {
        expect({
          reason,
          installKind,
          fix: ReceivingHistoryUtil.getTelemetryLostFix(reason, installKind),
        }).toEqual({
          reason,
          installKind,
          fix: TELEMETRY_LOST_WORDS[reason].fix,
        });
      }

      expect(ReceivingHistoryUtil.getTelemetryLostFix(reason)).toBe(
        TELEMETRY_LOST_WORDS[reason].fix,
      );
    }

    expect(
      ReceivingHistoryUtil.getTelemetryLostFix(
        TelemetryIngestLossReason.QueueLost,
        ServerInstallKind.DockerCompose,
      ),
    ).toBe(
      "Keep Valkey's data across restarts. On Docker Compose, set VALKEY_APPEND_ONLY=yes in config.env and run npm start. On Kubernetes, set valkey.queue.enabled: true for a queue Valkey kept on disk, or valkey.master.persistence.enabled: true, and run helm upgrade. If Valkey already keeps its data, read its log for a flush or a failover.",
    );
  });
});

import DnsRecordCheckJSON, {
  DnsRecordCheck,
  DnsRecordCheckOutcome,
  DnsRecordType,
} from "../../../Types/CustomDomain/DnsRecordCheck";
import { describeDnsRecordCheckInEnglish } from "../../../Types/CustomDomain/DnsRecordCheckWords";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE RUST SERVER SAYS OF A DNS RECORD'S CHECK IS WHAT THIS CODE SAYS (#18264).
 *
 * The Dashboard says what a lookup found with DnsRecordCheckWords, in the
 * reader's language. The server refuses verify-cname with the same words in
 * English, from a copy of its own
 * (rust/crates/ou-domain-core/src/custom_domains.rs), whose test says the
 * checks of this file. A sentence changed here alone fails this test, and
 * once the file has it (UPDATE_RUST_DNS_RECORD_CHECK_WORDS=1) the Rust one.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-domain-core/tests/fixtures/dns_record_check_words.json",
);

type Case = { check: JSONObject; english: string };

function read(check: JSONObject): DnsRecordCheck {
  const parsed: DnsRecordCheck | undefined = DnsRecordCheckJSON.fromJSON(check);

  if (!parsed) {
    throw new Error(`No check of a DNS record: ${JSON.stringify(check)}`);
  }

  return parsed;
}

describe("What the Rust server says of a DNS record's check", () => {
  const cases: Array<Case> = JSON.parse(fs.readFileSync(FIXTURE_FILE, "utf8"));

  test("is what this code says", () => {
    const said: Array<Case> = cases.map((item: Case): Case => {
      return {
        check: item.check,
        english: describeDnsRecordCheckInEnglish(read(item.check)),
      };
    });

    if (process.env["UPDATE_RUST_DNS_RECORD_CHECK_WORDS"]) {
      fs.writeFileSync(FIXTURE_FILE, `${JSON.stringify(said, null, 1)}\n`);
      return;
    }

    expect(cases).toEqual(said);
  });

  test("is said of every outcome of both kinds of record", () => {
    const covered: Set<string> = new Set(
      cases.map((item: Case): string => {
        const check: DnsRecordCheck = read(item.check);
        return `${check.type} ${check.outcome}`;
      }),
    );

    for (const type of Object.values(DnsRecordType)) {
      for (const outcome of Object.values(DnsRecordCheckOutcome)) {
        expect(covered).toContain(`${type} ${outcome}`);
      }
    }
  });
});

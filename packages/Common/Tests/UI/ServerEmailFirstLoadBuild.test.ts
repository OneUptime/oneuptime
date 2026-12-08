import { beforeAll, describe, expect, test } from "@jest/globals";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");
const FEATURE_SETS: string = path.resolve(
  COMMON_ROOT,
  "..",
  "App",
  "FeatureSet",
);
const UTILS: string = "Dashboard/src/Utils";

/*
 * WHAT THE DASHBOARD'S WORDS ABOUT A SERVER THAT CANNOT SEND EMAIL LOAD.
 *
 * Every page of the Dashboard is drawn in its frame (MasterPage), which
 * links to the Admin Dashboard's settings through Utils/ServerEmail. That
 * file also said whether a list of people asks which invitation emails were
 * not sent, which only a reader of the project's Email Logs is asked
 * (#9511): with the Email Log model, whose permissions it reads. Since an
 * on-call email's Email Log row keeps the page's notification it was sent
 * for (#13086), the model brings the on-call logs with it - the user's
 * on-call log and its timeline, the policy's execution log and its
 * timeline, the notification rule - which came with every page: some 12
 * KiB of a project's home as a browser is sent it over https, 127 KB before
 * compression. The question is canReadInvitationEmailsNotSent, in a file of
 * its own (Utils/InvitationEmailsNotSent), which only the lists that ask
 * import, and they load when they are opened.
 *
 * Built as the Dashboard builds (the shared esbuild config, for
 * production), with ServerEmail as the entry and the question as an
 * import() of its own, as the lists that ask load it (Helpers/FirstLoadBuild).
 * Their sources read "Common/..." and their packages through Common, which
 * is all the Common Test workflow installs.
 */

interface LeftOut {
  name: string;
  // Part of the path of every module of it, as the metafile names inputs.
  path: string;
}

const LOADED_BY_THE_LISTS_THAT_ASK: ReadonlyArray<LeftOut> = [
  {
    name: "whether a list asks which invitation emails were not sent",
    path: `${UTILS}/InvitationEmailsNotSent.ts`,
  },
  { name: "the Email Log model", path: "Models/DatabaseModels/EmailLog.ts" },
  {
    name: "the on-call log's timeline, which an Email Log row keeps (#13086)",
    path: "Models/DatabaseModels/UserOnCallLogTimeline.ts",
  },
  {
    name: "the user's on-call log",
    path: "Models/DatabaseModels/UserOnCallLog.ts",
  },
  {
    name: "the on-call policy's execution log",
    path: "Models/DatabaseModels/OnCallDutyPolicyExecutionLog.ts",
  },
  {
    name: "the execution log's timeline",
    path: "Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline.ts",
  },
];

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: [
      `export * from ${JSON.stringify(path.join(FEATURE_SETS, `${UTILS}/ServerEmail`))};`,
      // As the lists that ask load it: with the page, which loads when it is opened.
      `export const loadInvitationEmailsNotSent = () => import(${JSON.stringify(
        path.join(FEATURE_SETS, `${UTILS}/InvitationEmailsNotSent`),
      )});`,
    ],
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [path.join(COMMON_ROOT, "node_modules")],
  });
}, 300000);

describe("what the Dashboard's words about sending email put in every page's first load", () => {
  test("is ServerEmail, with the Team Member model a list's Resend Invitation asks about", () => {
    expect(
      inputsUnder(built!.firstLoad, `${UTILS}/ServerEmail.ts`),
    ).toHaveLength(1);
    expect(
      inputsUnder(built!.firstLoad, "Models/DatabaseModels/TeamMember.ts"),
    ).toHaveLength(1);
  });

  test.each(
    LOADED_BY_THE_LISTS_THAT_ASK.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, which loads with the lists that ask",
    (_name: string, leftOut: LeftOut) => {
      expect(inputsUnder(built!.firstLoad, leftOut.path)).toEqual([]);
      expect(inputsUnder(built!.loadedLater, leftOut.path)).toHaveLength(1);
    },
  );
});

import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE SCIM GUIDE SAYS OF WHO JOINS AT ONCE, HELD TO THE CODE (#9899).
 *
 * On OneUptime Cloud a SCIM create or a group add used to make an account
 * the connection had just created a member, and invite one that existed:
 * the project's list of users - Member or Invited - said which addresses
 * already had an account. Now everybody who has not joined the project is
 * invited, whoever made their account, and shows by the name the identity
 * provider sent until they accept; only someone who has joined already is
 * added at once. A self-hosted install adds both. The English guide says
 * so wherever it said the old rule (IdentityDocsTranslations holds every
 * other language to it, and FormerMemberAccessDocs to the paragraph's
 * place), and ProjectSCIMAccountPolicy does what it says.
 *
 * The policy and the SCIM server are in ee/, which the App Test job
 * deletes first: what they do is checked where the checkout has them, and
 * the Enterprise Edition Test runs this suite with ee/ present.
 */

const PACKAGES_DIR: string = path.resolve(__dirname, "../../../..");
const REPO_ROOT: string = path.resolve(PACKAGES_DIR, "..");

const GUIDE: string =
  "packages/App/FeatureSet/Docs/Content/en/identity/scim.md";
const PG_SCIM: string = "ee/Rust/ou-ee/src/pg_scim.rs";
const SCIM_API: string = "ee/Rust/ou-ee/src/scim.rs";
const SCIM_PEOPLE: string = "ee/Rust/ou-ee/src/scim_people.rs";

function read(relativeToRepository: string): string {
  return fs.readFileSync(path.join(REPO_ROOT, relativeToRepository), "utf8");
}

/*
 * Whether the checkout includes ee/ (App Test deletes ee/ before running;
 * Enterprise Edition Test keeps ee/). When ee/ is present, the Rust SCIM
 * files must exist — never silently skip.
 */
function hasEe(): boolean {
  return fs.existsSync(path.join(REPO_ROOT, "ee"));
}

describe("the SCIM guide's rule for who joins at once (#9899)", () => {
  it("the diagram says anyone not in the project yet is invited on OneUptime Cloud", () => {
    expect(read(GUIDE)).toContain(
      "Note over O: Added to the default teams.<br/>On OneUptime Cloud, anyone not<br/>in the project yet is invited instead",
    );
  });

  it("the paragraph under it says whoever made the account does not matter", () => {
    expect(read(GUIDE)).toContain(
      "On OneUptime Cloud, someone who is not in your project yet joins once they accept the invitation, whether SCIM made their OneUptime account or they already had one (see the [FAQ](#frequently-asked-questions)).",
    );
  });

  it("the FAQ says an existing user is invited as a user SCIM creates is, and shows by the provider's name until they join", () => {
    const guide: string = read(GUIDE);

    expect(guide).toContain(
      "The existing user is **invited** to the teams instead, and receives the usual invitation email, as a user SCIM creates is.",
    );
    expect(guide).toContain(
      "Until then they are listed as pending, by the name your identity provider sent, so your project's list of users reads the same whether or not someone already had a OneUptime account.",
    );
  });

  it("the FAQ says only members are added at once everywhere, and users SCIM creates too on a self-hosted installation", () => {
    const guide: string = read(GUIDE);

    expect(guide).toContain(
      "Users who are members of your project are added straight away everywhere, and on a self-hosted installation so are the users SCIM creates itself.",
    );
    // The old rule, which said which addresses had an account.
    expect(guide).not.toContain(
      "Users SCIM creates itself and users who are members of your project are added straight away everywhere.",
    );
    expect(guide).not.toContain("an existing<br/>account is invited instead");
  });

  it("and the Rust SCIM implementation exists when ee/ is present and never branches on userWasCreatedByScim", () => {
    if (!hasEe()) {
      return;
    }

    for (const file of [PG_SCIM, SCIM_API, SCIM_PEOPLE]) {
      expect({
        file,
        exists: fs.existsSync(path.join(REPO_ROOT, file)),
      }).toEqual({ file, exists: true });
      const code: string = read(file);
      expect(code).not.toContain("userWasCreatedByScim");
      expect(code).not.toContain("user_was_created_by_scim");
    }

    // Rust SCIM tracks hosted billing mode.
    expect(read(PG_SCIM)).toContain("self.is_billing_enabled");

    /*
     * And adds a membership through TeamMember's own create, whose hooks
     * mail the invitation, by the guide's rule: at once on a self-hosted
     * install (billing off) or for someone who has joined the project
     * already, else invited, by the name the identity provider sent.
     */
    const people: string = read(SCIM_PEOPLE);
    const start: number = people.indexOf("async fn add_to_team(");
    expect(start).toBeGreaterThan(-1);
    const addToTeam: string = people.slice(
      start,
      people.indexOf("\n    }\n", start),
    );
    expect(addToTeam).toContain('create_with(table("TeamMember")?');
    expect(addToTeam).toContain('"hasAcceptedInvitation".to_string(),');
    expect(addToTeam).toContain(
      "json!(!self.is_billing_enabled() || has_joined)",
    );
    expect(addToTeam).toContain('"inviteeName"');
  });
});

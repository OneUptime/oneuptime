import ForgejoWebhookParser from "../../../../../Server/Utils/CodeRepository/CodeHost/ForgejoWebhookParser";
import {
  CodeHostCommentKind,
  CodeHostCommentWebhookEvent,
  CodeHostPullRequestWebhookEvent,
  CodeHostUnsupportedWebhookEvent,
  CodeHostWebhookEvent,
  CodeHostWebhookEventKind,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostWebhookTypes";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import { GitHubCommandSurface } from "../../../../../Types/CodeRepository/GitHubCommand";
import { JSONObject } from "../../../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

const SECRET: string = "forgejo-webhook-secret-42";
const SAMPLE_SHA: string = "b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3";
const MERGE_SHA: string = "9988776655443322110099887766554433221100";

function repoPayload(overrides?: Partial<JSONObject>): JSONObject {
  return {
    id: 77,
    name: "payments",
    full_name: "acme/payments",
    html_url: "https://codeberg.org/acme/payments",
    owner: { login: "acme" },
    ...overrides,
  };
}

function userPayload(overrides?: Partial<JSONObject>): JSONObject {
  return {
    id: 501,
    login: "bob",
    username: "bob",
    type: "User",
    ...overrides,
  };
}

describe("ForgejoWebhookParser", () => {
  describe("HMAC-SHA256 verification", () => {
    test("verifies X-Forgejo-Signature (raw hex, uppercase hex, and optional sha256= prefix)", () => {
      const rawBody: string = '{"action":"created","issue":{"number":12}}';
      const hex: string = ForgejoWebhookParser.computeSignatureHex(
        rawBody,
        SECRET,
      );

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: { "X-Forgejo-Signature": hex },
        }),
      ).toEqual({ valid: true });

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: { "x-forgejo-signature": hex.toUpperCase() },
        }),
      ).toEqual({ valid: true });

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: { "x-forgejo-signature": `sha256=${hex}` },
        }),
      ).toEqual({ valid: true });
    });

    test("verifies X-Gitea-Signature and X-Hub-Signature-256", () => {
      const rawBody: string = '{"action":"opened","number":5}';
      const hex: string = ForgejoWebhookParser.computeSignatureHex(
        rawBody,
        SECRET,
      );

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: { "X-Gitea-Signature": hex },
        }),
      ).toEqual({ valid: true });

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: { "X-Hub-Signature-256": `sha256=${hex}` },
        }),
      ).toEqual({ valid: true });

      // X-Hub-Signature-256 requires the sha256= prefix.
      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: { "X-Hub-Signature-256": hex },
        }),
      ).toEqual({ valid: false, reason: "invalid-signature" });
    });

    test("verifies all present signature headers and rejects if any one header is forged", () => {
      const rawBody: string = '{"action":"created"}';
      const validHex: string = ForgejoWebhookParser.computeSignatureHex(
        rawBody,
        SECRET,
      );
      const forgedHex: string = ForgejoWebhookParser.computeSignatureHex(
        '{"action":"tampered"}',
        SECRET,
      );

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: {
            "x-forgejo-signature": validHex,
            "x-gitea-signature": validHex,
            "x-hub-signature-256": `sha256=${validHex}`,
          },
        }),
      ).toEqual({ valid: true });

      // Valid fallback header must NOT rescue a forged primary header.
      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: {
            "x-forgejo-signature": forgedHex,
            "x-hub-signature-256": `sha256=${validHex}`,
          },
        }),
      ).toEqual({ valid: false, reason: "invalid-signature" });

      // Forged fallback header must also fail verification.
      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: {
            "x-forgejo-signature": validHex,
            "x-hub-signature-256": `sha256=${forgedHex}`,
          },
        }),
      ).toEqual({ valid: false, reason: "invalid-signature" });
    });

    test("verifies non-JSON.stringify fixed-point raw bytes and rejects replayed bytes with whitespace changes", () => {
      const rawBody: string =
        '{"action": "created", "title":"caf\\u00e9 crash", "counts":{"2":"b","1":"a"}}';
      const hex: string = ForgejoWebhookParser.computeSignatureHex(
        rawBody,
        SECRET,
      );

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: { "x-forgejo-signature": hex },
        }),
      ).toEqual({ valid: true });

      const cosmeticallyAltered: string = JSON.stringify(JSON.parse(rawBody));
      expect(cosmeticallyAltered).not.toBe(rawBody);

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody: cosmeticallyAltered,
          secret: SECRET,
          headers: { "x-forgejo-signature": hex },
        }),
      ).toEqual({ valid: false, reason: "invalid-signature" });
    });

    test("fails closed on missing signature, missing rawBody, missing secret, or malformed hex", () => {
      const rawBody: string = '{"action":"opened"}';
      const hex: string = ForgejoWebhookParser.computeSignatureHex(
        rawBody,
        SECRET,
      );

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: {},
        }),
      ).toEqual({ valid: false, reason: "missing-signature" });

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody: undefined,
          secret: SECRET,
          headers: { "x-forgejo-signature": hex },
        }),
      ).toEqual({ valid: false, reason: "missing-raw-body" });

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: "",
          headers: { "x-forgejo-signature": hex },
        }),
      ).toEqual({ valid: false, reason: "missing-secret" });

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: "   ",
          headers: { "x-forgejo-signature": hex },
        }),
      ).toEqual({ valid: false, reason: "missing-secret" });

      expect(
        ForgejoWebhookParser.verifyHeaders({
          rawBody,
          secret: SECRET,
          headers: { "x-forgejo-signature": "not-valid-hex" },
        }),
      ).toEqual({ valid: false, reason: "invalid-signature" });
    });
  });

  describe("host label, event, and delivery header detection", () => {
    test("distinguishes Forgejo vs Gitea headers cleanly", () => {
      expect(
        ForgejoWebhookParser.detectHostLabel({
          "X-Forgejo-Event": "issue_comment",
        }),
      ).toBe("Forgejo");

      expect(
        ForgejoWebhookParser.detectHostLabel({
          "X-Gitea-Event": "issue_comment",
        }),
      ).toBe("Gitea");

      expect(ForgejoWebhookParser.detectHostLabel({}, "Gitea")).toBe("Gitea");
      expect(ForgejoWebhookParser.detectHostLabel({})).toBe("Forgejo");

      expect(
        ForgejoWebhookParser.extractDeliveryId({
          "X-Gitea-Delivery": "gitea-del-9",
        }),
      ).toBe("gitea-del-9");
    });
  });

  describe("issue_comment and pull_request_comment", () => {
    test("parses an issue comment on an issue", () => {
      const parsed: CodeHostWebhookEvent = ForgejoWebhookParser.parse({
        headers: {
          "x-forgejo-event": "issue_comment",
          "x-forgejo-delivery": "fg-del-1",
        },
        payload: {
          action: "created",
          is_pull: false,
          repository: repoPayload(),
          sender: userPayload(),
          issue: {
            number: 44,
            title: "Timeout under heavy load",
            html_url: "https://codeberg.org/acme/payments/issues/44",
          },
          comment: {
            id: 9001,
            body: "@oneuptime implement this with exponential backoff",
            user: userPayload(),
          },
        },
      });

      expect(parsed.kind).toBe(CodeHostWebhookEventKind.Comment);
      const comment: CodeHostCommentWebhookEvent =
        parsed as CodeHostCommentWebhookEvent;
      expect(comment.provider).toBe(CodeRepositoryType.Forgejo);
      expect(comment.hostLabel).toBe("Forgejo");
      expect(comment.deliveryId).toBe("fg-del-1");
      expect(comment.surface).toBe(GitHubCommandSurface.Issue);
      expect(comment.commentKind).toBe(CodeHostCommentKind.IssueComment);
      expect(comment.conversationNumber).toBe(44);
      expect(comment.commentId).toBe(9001);
      expect(comment.action).toBe("created");
      expect(comment.sender.login).toBe("bob");
      expect(comment.sender.isBot).toBe(false);
    });

    test("detects pull request comments via is_pull=true, issue.pull_request, or pull_request_comment event", () => {
      const viaIsPull: CodeHostCommentWebhookEvent = ForgejoWebhookParser.parse(
        {
          headers: { "x-gitea-event": "issue_comment" },
          payload: {
            action: "created",
            is_pull: true,
            repository: repoPayload(),
            sender: userPayload(),
            issue: { number: 19, title: "Fix cache key" },
            comment: { id: 9002, body: "@oneuptime production review" },
          },
        },
      ) as CodeHostCommentWebhookEvent;

      expect(viaIsPull.hostLabel).toBe("Gitea");
      expect(viaIsPull.surface).toBe(GitHubCommandSurface.PullRequest);
      expect(viaIsPull.commentKind).toBe(
        CodeHostCommentKind.PullRequestComment,
      );

      const viaIssuePrKey: CodeHostCommentWebhookEvent =
        ForgejoWebhookParser.parse({
          event: "issue_comment",
          payload: {
            action: "edited",
            repository: repoPayload(),
            sender: userPayload(),
            issue: {
              number: 20,
              pull_request: { merged: false },
            },
            comment: { id: 9003, body: "@oneuptime review" },
            changes: { body: { from: "Initial draft" } },
          },
        }) as CodeHostCommentWebhookEvent;

      expect(viaIssuePrKey.surface).toBe(GitHubCommandSurface.PullRequest);
      expect(viaIssuePrKey.action).toBe("edited");
      expect(viaIssuePrKey.bodyBeforeEdit).toBe("Initial draft");

      const viaPrCommentEvent: CodeHostCommentWebhookEvent =
        ForgejoWebhookParser.parse({
          event: "pull_request_comment",
          payload: {
            action: "created",
            repository: repoPayload(),
            sender: userPayload(),
            issue: { number: 21 },
            comment: { id: 9004, body: "@oneuptime cancel" },
          },
        }) as CodeHostCommentWebhookEvent;

      expect(viaPrCommentEvent.surface).toBe(GitHubCommandSurface.PullRequest);
    });
  });

  describe("pull_request", () => {
    test("normalizes both 'synchronized' (Gitea/Forgejo) and 'synchronize' (GitHub) actions", () => {
      const basePr: JSONObject = {
        number: 15,
        title: "Refactor billing queue",
        state: "open",
        merged: false,
        draft: false,
        html_url: "https://codeberg.org/acme/payments/pulls/15",
        user: userPayload(),
        head: { ref: "feat/billing", sha: SAMPLE_SHA, repo: { id: 77 } },
        base: { ref: "main", sha: "0000", repo: { id: 77 } },
      };

      const giteaSync: CodeHostPullRequestWebhookEvent =
        ForgejoWebhookParser.parse({
          headers: { "x-gitea-event": "pull_request" },
          payload: {
            action: "synchronized",
            repository: repoPayload(),
            sender: userPayload(),
            pull_request: basePr,
          },
        }) as CodeHostPullRequestWebhookEvent;

      expect(giteaSync.kind).toBe(CodeHostWebhookEventKind.PullRequest);
      expect(giteaSync.action).toBe("synchronize");
      expect(giteaSync.isOpen).toBe(true);
      expect(giteaSync.isFromFork).toBe(false);
      expect(giteaSync.isDraft).toBe(false);

      const githubStyleSync: CodeHostPullRequestWebhookEvent =
        ForgejoWebhookParser.parse({
          headers: { "x-forgejo-event": "pull_request" },
          payload: {
            action: "synchronize",
            repository: repoPayload(),
            sender: userPayload(),
            pull_request: basePr,
          },
        }) as CodeHostPullRequestWebhookEvent;

      expect(githubStyleSync.action).toBe("synchronize");
    });

    test("detects merged PR, unmerged closed PR, fork PR, AGit refs/for head, WIP draft, and review_requested", () => {
      const merged: CodeHostPullRequestWebhookEvent =
        ForgejoWebhookParser.parse({
          event: "pull_request",
          payload: {
            action: "closed",
            repository: repoPayload(),
            sender: userPayload(),
            pull_request: {
              number: 16,
              title: "Fix memory leak",
              state: "closed",
              merged: true,
              merge_commit_sha: MERGE_SHA,
              merged_at: "2026-10-02T09:30:00Z",
              user: userPayload(),
              head: {
                ref: "oneuptime-fix-16",
                sha: SAMPLE_SHA,
                repo: { id: 77 },
              },
              base: { ref: "main", repo: { id: 77 } },
            },
          },
        }) as CodeHostPullRequestWebhookEvent;

      expect(merged.action).toBe("merged");
      expect(merged.isMerged).toBe(true);
      expect(merged.isOpen).toBe(false);
      expect(merged.mergeCommitSha).toBe(MERGE_SHA);
      expect(merged.mergedAt?.toISOString()).toBe("2026-10-02T09:30:00.000Z");

      // AGit pull request: head.ref starts with refs/, treated like a fork!
      const agitPr: CodeHostPullRequestWebhookEvent =
        ForgejoWebhookParser.parse({
          event: "pull_request",
          payload: {
            action: "opened",
            repository: repoPayload(),
            sender: userPayload(),
            pull_request: {
              number: 17,
              title: "WIP: AGit submission",
              state: "open",
              merged: false,
              draft: false,
              user: userPayload(),
              head: {
                ref: "refs/pull/17/head",
                sha: SAMPLE_SHA,
                repo: { id: 77 },
              },
              base: { ref: "main", repo: { id: 77 } },
            },
          },
        }) as CodeHostPullRequestWebhookEvent;

      expect(agitPr.isFromFork).toBe(true);
      expect(agitPr.isDraft).toBe(true);

      const reviewReq: CodeHostPullRequestWebhookEvent =
        ForgejoWebhookParser.parse({
          event: "pull_request",
          payload: {
            action: "review_requested",
            repository: repoPayload(),
            sender: userPayload(),
            requested_reviewer: { login: "oneuptime-bot" },
            pull_request: {
              number: 18,
              title: "Add health check",
              state: "open",
              merged: false,
              user: userPayload(),
              head: { ref: "feat/health", sha: SAMPLE_SHA, repo: { id: 77 } },
              base: { ref: "main", repo: { id: 77 } },
            },
          },
        }) as CodeHostPullRequestWebhookEvent;

      expect(reviewReq.action).toBe("review_requested");
      expect(reviewReq.requestedReviewerLogin).toBe("oneuptime-bot");
    });
  });

  test("marks unsupported events cleanly", () => {
    const push: CodeHostWebhookEvent = ForgejoWebhookParser.parse({
      headers: { "x-forgejo-event": "push" },
      payload: { repository: repoPayload() },
    });

    expect(push.kind).toBe(CodeHostWebhookEventKind.Unsupported);
    expect((push as CodeHostUnsupportedWebhookEvent).reason).toBe(
      "event-not-interactive",
    );
  });
});

import GitLabWebhookParser, {
  GitLabWebhookEventName,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/GitLabWebhookParser";
import {
  CodeHostCommentKind,
  CodeHostCommentWebhookEvent,
  CodeHostPipelineWebhookEvent,
  CodeHostPullRequestWebhookEvent,
  CodeHostUnsupportedWebhookEvent,
  CodeHostWebhookEvent,
  CodeHostWebhookEventKind,
  CodeHostWebhookRepositoryRef,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostWebhookTypes";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import { GitHubCommandSurface } from "../../../../../Types/CodeRepository/GitHubCommand";
import { JSONObject } from "../../../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

const SAMPLE_SHA: string = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
const MERGE_SHA: string = "1122334455667788990011223344556677889900";

function projectPayload(overrides?: Partial<JSONObject>): JSONObject {
  return {
    id: 42,
    name: "checkout-api",
    namespace: "acme/platform",
    path_with_namespace: "acme/platform/checkout-api",
    web_url: "https://gitlab.example.com/acme/platform/checkout-api",
    ...overrides,
  };
}

function userPayload(overrides?: Partial<JSONObject>): JSONObject {
  return {
    id: 101,
    username: "alice",
    name: "Alice Dev",
    ...overrides,
  };
}

describe("GitLabWebhookParser", () => {
  describe("verifySecretToken", () => {
    test("accepts an exact token match", () => {
      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "gl-webhook-secret-99!",
          secret: "gl-webhook-secret-99!",
        }),
      ).toBe(true);
    });

    test("accepts matching Unicode tokens", () => {
      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "café-token-🔑",
          secret: "café-token-🔑",
        }),
      ).toBe(true);
    });

    test("rejects mismatched tokens of same or different lengths without throwing", () => {
      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "gl-webhook-secret-98!",
          secret: "gl-webhook-secret-99!",
        }),
      ).toBe(false);

      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "short",
          secret: "a-much-longer-secret-token",
        }),
      ).toBe(false);

      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "gl-webhook-secret",
          secret: "gl-webhook-secret-extra",
        }),
      ).toBe(false);
    });

    test("fails closed when secret or token is missing, empty, or whitespace-only secret", () => {
      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "anything",
          secret: undefined,
        }),
      ).toBe(false);

      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "anything",
          secret: "",
        }),
      ).toBe(false);

      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "   ",
          secret: "   ",
        }),
      ).toBe(false);

      expect(
        GitLabWebhookParser.verifySecretToken({
          token: undefined,
          secret: "secret",
        }),
      ).toBe(false);

      expect(
        GitLabWebhookParser.verifySecretToken({
          token: "",
          secret: "secret",
        }),
      ).toBe(false);
    });
  });

  describe("headers and repository extraction", () => {
    test("reads headers case-insensitively", () => {
      const headers: Record<string, string> = {
        "X-Gitlab-Token": "tok-123",
        "X-Gitlab-Event": "Note Hook",
        "X-Gitlab-Event-UUID": "uuid-abc-123",
      };

      expect(GitLabWebhookParser.extractToken(headers)).toBe("tok-123");
      expect(GitLabWebhookParser.extractEventName(headers)).toBe("Note Hook");
      expect(GitLabWebhookParser.extractDeliveryId(headers)).toBe(
        "uuid-abc-123",
      );
    });

    test("falls back to object_kind when X-Gitlab-Event header is absent", () => {
      expect(
        GitLabWebhookParser.extractEventName(undefined, {
          object_kind: "note",
        }),
      ).toBe(GitLabWebhookEventName.NoteHook);
      expect(
        GitLabWebhookParser.extractEventName(undefined, {
          object_kind: "merge_request",
        }),
      ).toBe(GitLabWebhookEventName.MergeRequestHook);
      expect(
        GitLabWebhookParser.extractEventName(undefined, {
          object_kind: "pipeline",
        }),
      ).toBe(GitLabWebhookEventName.PipelineHook);
    });

    test("splits nested GitLab group paths on the last slash", () => {
      const repo: CodeHostWebhookRepositoryRef | null =
        GitLabWebhookParser.extractRepository({
          project: projectPayload({
            path_with_namespace: "acme/org/sub-group/checkout-api",
          }),
        });

      expect(repo).toEqual({
        externalId: "42",
        organizationName: "acme/org/sub-group",
        repositoryName: "checkout-api",
        webUrl: "https://gitlab.example.com/acme/platform/checkout-api",
      });
    });

    test("returns null for missing or malformed project", () => {
      expect(GitLabWebhookParser.extractRepository({})).toBeNull();
      expect(
        GitLabWebhookParser.extractRepository({
          project: { path_with_namespace: "noslash" },
        }),
      ).toBeNull();
    });
  });

  describe("Note Hook", () => {
    test("parses a merge request note using merge_request.iid (not global noteable_id)", () => {
      const parsed: CodeHostWebhookEvent = GitLabWebhookParser.parse({
        headers: {
          "x-gitlab-event": "Note Hook",
          "x-gitlab-event-uuid": "del-note-1",
        },
        payload: {
          object_kind: "note",
          event_type: "note",
          project: projectPayload(),
          user: userPayload(),
          object_attributes: {
            id: 5001,
            note: "@oneuptime revise this to handle retries",
            noteable_type: "MergeRequest",
            noteable_id: 999999,
            action: "create",
            system: false,
            type: null,
          },
          merge_request: {
            iid: 17,
            title: "Retry payment webhooks",
            url: "https://gitlab.example.com/acme/platform/checkout-api/-/merge_requests/17",
          },
        },
      });

      expect(parsed.kind).toBe(CodeHostWebhookEventKind.Comment);
      const comment: CodeHostCommentWebhookEvent =
        parsed as CodeHostCommentWebhookEvent;
      expect(comment.provider).toBe(CodeRepositoryType.GitLab);
      expect(comment.hostLabel).toBe("GitLab");
      expect(comment.deliveryId).toBe("del-note-1");
      expect(comment.surface).toBe(GitHubCommandSurface.PullRequest);
      expect(comment.commentKind).toBe(CodeHostCommentKind.PullRequestComment);
      expect(comment.conversationNumber).toBe(17);
      expect(comment.commentId).toBe(5001);
      expect(comment.action).toBe("created");
      expect(comment.body).toBe("@oneuptime revise this to handle retries");
      expect(comment.sender).toEqual({
        id: "101",
        login: "alice",
        isBot: false,
      });
      expect(comment.isSystemNote).toBe(false);
    });

    test("parses a DiffNote on a merge request as DiffComment", () => {
      const parsed: CodeHostWebhookEvent = GitLabWebhookParser.parse({
        event: "Note Hook",
        payload: {
          object_kind: "note",
          project: projectPayload(),
          user: userPayload(),
          object_attributes: {
            id: 5002,
            note: "@oneuptime review",
            noteable_type: "MergeRequest",
            type: "DiffNote",
          },
          merge_request: { iid: 21 },
        },
      });

      expect(parsed.kind).toBe(CodeHostWebhookEventKind.Comment);
      const comment: CodeHostCommentWebhookEvent =
        parsed as CodeHostCommentWebhookEvent;
      expect(comment.commentKind).toBe(CodeHostCommentKind.DiffComment);
      // Older GitLab versions omit `action` on creation.
      expect(comment.action).toBe("created");
    });

    test("parses an issue note with surface Issue", () => {
      const parsed: CodeHostWebhookEvent = GitLabWebhookParser.parse({
        event: "Note Hook",
        payload: {
          object_kind: "note",
          project: projectPayload(),
          user: userPayload(),
          object_attributes: {
            id: 5003,
            note: "@oneuptime implement this",
            noteable_type: "Issue",
            action: "create",
          },
          issue: {
            iid: 88,
            title: "Fix null pointer in invoice handler",
            url: "https://gitlab.example.com/acme/platform/checkout-api/-/issues/88",
          },
        },
      });

      expect(parsed.kind).toBe(CodeHostWebhookEventKind.Comment);
      const comment: CodeHostCommentWebhookEvent =
        parsed as CodeHostCommentWebhookEvent;
      expect(comment.surface).toBe(GitHubCommandSurface.Issue);
      expect(comment.commentKind).toBe(CodeHostCommentKind.IssueComment);
      expect(comment.conversationNumber).toBe(88);
      expect(comment.conversationTitle).toBe(
        "Fix null pointer in invoice handler",
      );
    });

    test("captures bodyBeforeEdit on edited note updates", () => {
      const parsed: CodeHostWebhookEvent = GitLabWebhookParser.parse({
        event: "Note Hook",
        payload: {
          object_kind: "note",
          project: projectPayload(),
          user: userPayload(),
          object_attributes: {
            id: 5004,
            note: "@oneuptime review this",
            noteable_type: "MergeRequest",
            action: "update",
          },
          changes: {
            note: {
              previous: "Looks good so far",
              current: "@oneuptime review this",
            },
          },
          merge_request: { iid: 5 },
        },
      });

      expect(parsed.kind).toBe(CodeHostWebhookEventKind.Comment);
      const comment: CodeHostCommentWebhookEvent =
        parsed as CodeHostCommentWebhookEvent;
      expect(comment.action).toBe("edited");
      expect(comment.bodyBeforeEdit).toBe("Looks good so far");
    });

    test("flags system notes and GitLab bot users accurately", () => {
      const parsed: CodeHostWebhookEvent = GitLabWebhookParser.parse({
        event: "Note Hook",
        payload: {
          object_kind: "note",
          project: projectPayload(),
          user: userPayload({
            username: "project_42_bot_a1b2c3d4",
          }),
          object_attributes: {
            id: 5005,
            note: "marked this merge request as ready",
            noteable_type: "MergeRequest",
            system: true,
          },
          merge_request: { iid: 9 },
        },
      });

      expect(parsed.kind).toBe(CodeHostWebhookEventKind.Comment);
      const comment: CodeHostCommentWebhookEvent =
        parsed as CodeHostCommentWebhookEvent;
      expect(comment.isSystemNote).toBe(true);
      expect(comment.sender.isBot).toBe(true);
    });

    test("marks Commit, Snippet, and confidential notes as Unsupported", () => {
      const commitNote: CodeHostWebhookEvent = GitLabWebhookParser.parse({
        event: "Note Hook",
        payload: {
          object_kind: "note",
          project: projectPayload(),
          user: userPayload(),
          object_attributes: {
            id: 5006,
            note: "@oneuptime review",
            noteable_type: "Commit",
          },
        },
      });

      expect(commitNote.kind).toBe(CodeHostWebhookEventKind.Unsupported);
      expect((commitNote as CodeHostUnsupportedWebhookEvent).reason).toBe(
        "noteable-type-not-supported",
      );

      const confidentialNote: CodeHostWebhookEvent = GitLabWebhookParser.parse({
        event: "Note Hook",
        payload: {
          object_kind: "note",
          event_type: "confidential_note",
          project: projectPayload(),
          user: userPayload(),
          object_attributes: {
            id: 5007,
            note: "@oneuptime implement",
            noteable_type: "Issue",
          },
          issue: { iid: 3 },
        },
      });

      expect(confidentialNote.kind).toBe(CodeHostWebhookEventKind.Unsupported);
      expect((confidentialNote as CodeHostUnsupportedWebhookEvent).reason).toBe(
        "confidential-note-not-supported",
      );
    });
  });

  describe("Merge Request Hook", () => {
    test("parses open, reopen, push (oldrev -> synchronize), and ready_for_review actions", () => {
      const baseAttrs: JSONObject = {
        iid: 33,
        title: "Add circuit breaker",
        state: "opened",
        draft: false,
        source_branch: "feat/breaker",
        target_branch: "main",
        source_project_id: 42,
        target_project_id: 42,
        author_id: 101,
        url: "https://gitlab.example.com/acme/platform/checkout-api/-/merge_requests/33",
        last_commit: { id: SAMPLE_SHA },
      };

      const opened: CodeHostPullRequestWebhookEvent = GitLabWebhookParser.parse(
        {
          event: "Merge Request Hook",
          payload: {
            object_kind: "merge_request",
            project: projectPayload(),
            user: userPayload(),
            object_attributes: { ...baseAttrs, action: "open" },
          },
        },
      ) as CodeHostPullRequestWebhookEvent;

      expect(opened.kind).toBe(CodeHostWebhookEventKind.PullRequest);
      expect(opened.action).toBe("opened");
      expect(opened.pullRequestNumber).toBe(33);
      expect(opened.isOpen).toBe(true);
      expect(opened.isDraft).toBe(false);
      expect(opened.isFromFork).toBe(false);
      expect(opened.headSha).toBe(SAMPLE_SHA);
      expect(opened.author).toEqual({
        id: "101",
        login: "alice",
        isBot: false,
      });

      const pushed: CodeHostPullRequestWebhookEvent = GitLabWebhookParser.parse(
        {
          event: "Merge Request Hook",
          payload: {
            object_kind: "merge_request",
            project: projectPayload(),
            user: userPayload(),
            object_attributes: {
              ...baseAttrs,
              action: "update",
              oldrev: "0000000000000000000000000000000000000001",
            },
          },
        },
      ) as CodeHostPullRequestWebhookEvent;

      expect(pushed.action).toBe("synchronize");

      const readyFromDraft: CodeHostPullRequestWebhookEvent =
        GitLabWebhookParser.parse({
          event: "Merge Request Hook",
          payload: {
            object_kind: "merge_request",
            project: projectPayload(),
            user: userPayload(),
            object_attributes: { ...baseAttrs, action: "update", draft: false },
            changes: { draft: { previous: true, current: false } },
          },
        }) as CodeHostPullRequestWebhookEvent;

      expect(readyFromDraft.action).toBe("ready_for_review");

      const metadataEdit: CodeHostPullRequestWebhookEvent =
        GitLabWebhookParser.parse({
          event: "Merge Request Hook",
          payload: {
            object_kind: "merge_request",
            project: projectPayload(),
            user: userPayload(),
            object_attributes: { ...baseAttrs, action: "update" },
            changes: { description: { previous: "a", current: "b" } },
          },
        }) as CodeHostPullRequestWebhookEvent;

      expect(metadataEdit.action).toBe("other");
    });

    test("parses merged MR with merge_commit_sha and merged_at, and detects forks and drafts", () => {
      const merged: CodeHostPullRequestWebhookEvent = GitLabWebhookParser.parse(
        {
          event: "Merge Request Hook",
          payload: {
            object_kind: "merge_request",
            project: projectPayload(),
            user: userPayload(),
            object_attributes: {
              iid: 34,
              title: "Fix retry leak",
              state: "merged",
              action: "merge",
              source_branch: "oneuptime-fix-34",
              target_branch: "main",
              source_project_id: 99,
              target_project_id: 42,
              merge_commit_sha: MERGE_SHA,
              merged_at: "2026-10-01T12:00:00Z",
              last_commit: { id: SAMPLE_SHA },
            },
          },
        },
      ) as CodeHostPullRequestWebhookEvent;

      expect(merged.action).toBe("merged");
      expect(merged.isMerged).toBe(true);
      expect(merged.isOpen).toBe(false);
      expect(merged.isFromFork).toBe(true);
      expect(merged.mergeCommitSha).toBe(MERGE_SHA);
      expect(merged.mergedAt?.toISOString()).toBe("2026-10-01T12:00:00.000Z");

      const wipMr: CodeHostPullRequestWebhookEvent = GitLabWebhookParser.parse({
        event: "Merge Request Hook",
        payload: {
          object_kind: "merge_request",
          project: projectPayload(),
          user: userPayload(),
          object_attributes: {
            iid: 35,
            title: "Draft: Experiment",
            state: "opened",
            action: "open",
            source_branch: "exp",
            target_branch: "main",
            source_project_id: 42,
            target_project_id: 42,
          },
        },
      }) as CodeHostPullRequestWebhookEvent;

      expect(wipMr.isDraft).toBe(true);
    });
  });

  describe("Pipeline Hook", () => {
    test("parses merge request and branch pipeline hooks", () => {
      const mrPipeline: CodeHostPipelineWebhookEvent =
        GitLabWebhookParser.parse({
          headers: {
            "x-gitlab-event": "Pipeline Hook",
            "x-gitlab-event-uuid": "pipe-uuid-1",
          },
          payload: {
            object_kind: "pipeline",
            project: projectPayload(),
            object_attributes: {
              id: 777,
              ref: "oneuptime-fix-12",
              sha: SAMPLE_SHA,
              status: "success",
            },
            merge_request: {
              iid: 12,
              source_branch: "oneuptime-fix-12",
            },
          },
        }) as CodeHostPipelineWebhookEvent;

      expect(mrPipeline.kind).toBe(CodeHostWebhookEventKind.Pipeline);
      expect(mrPipeline.deliveryId).toBe("pipe-uuid-1");
      expect(mrPipeline.pipelineId).toBe(777);
      expect(mrPipeline.ref).toBe("oneuptime-fix-12");
      expect(mrPipeline.headSha).toBe(SAMPLE_SHA);
      expect(mrPipeline.status).toBe("success");
      expect(mrPipeline.pullRequestNumber).toBe(12);

      const branchPipeline: CodeHostPipelineWebhookEvent =
        GitLabWebhookParser.parse({
          event: "Pipeline Hook",
          payload: {
            object_kind: "pipeline",
            project: projectPayload(),
            object_attributes: {
              id: 778,
              ref: "oneuptime-fix-99",
              status: "failed",
            },
            commit: { id: SAMPLE_SHA },
          },
        }) as CodeHostPipelineWebhookEvent;

      expect(branchPipeline.kind).toBe(CodeHostWebhookEventKind.Pipeline);
      expect(branchPipeline.pullRequestNumber).toBeUndefined();
      expect(branchPipeline.headSha).toBe(SAMPLE_SHA);
      expect(branchPipeline.status).toBe("failed");
    });
  });

  test("returns Unsupported for non-interactive GitLab events", () => {
    const pushEvent: CodeHostWebhookEvent = GitLabWebhookParser.parse({
      event: "Push Hook",
      payload: {
        object_kind: "push",
        project: projectPayload(),
      },
    });

    expect(pushEvent.kind).toBe(CodeHostWebhookEventKind.Unsupported);
    expect((pushEvent as CodeHostUnsupportedWebhookEvent).reason).toBe(
      "event-not-interactive",
    );
  });
});

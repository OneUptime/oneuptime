# ChatGPT plugin

The package OneUptime uploads to the ChatGPT plugin directory, which ChatGPT and Codex share, to list its hosted MCP server, `https://oneuptime.com/mcp`. It follows OpenAI's [plugin package format](https://developers.openai.com/plugins/build/plugins): the portable Agent Plugins format, with OpenAI's settings under `extensions["com.openai"]`. It also carries the coding agent plugin's eight skills, which ChatGPT and Codex load from `skills/`.

| File          | What it holds                                                                                                            |
| ------------- | ------------------------------------------------------------------------------------------------------------------------ |
| `plugin.json` | The listing (name, descriptions, links, icons), the review test cases and the release notes.                             |
| `mcp.json`    | The server: streamable HTTP at `https://oneuptime.com/mcp`, signed in to with OAuth for read and write access.           |
| `assets/`     | The listing icon (512px) and the composer icon (192px): OneUptime's app icon.                                            |
| `skills/`     | Not in this folder: the build takes the eight skills from `../CodingAgentPlugin/skills/`, so one set serves every client. |

`mcp.json` declares the server's sign-in under `extensions["com.openai"].auth`, where OpenAI's portal reads it. Agent Plugins 1.0.0 itself defines no authentication fields, so a client that only knows that format reads the server entry as invalid; this package is built for OpenAI's.

[`Tests/Ops/ChatGPTPluginPackage.test.js`](../../../Tests/Ops/ChatGPTPluginPackage.test.js) holds what the listing says to what a person gets. ChatGPT calls only tools it is shown, and with no `?toolsets=` the server shows its `core` toolset (`CORE_TOOL_NAMES` in [`toolsets.rs`](../../../rust/crates/ou-mcp/src/toolsets.rs)). So each line under **What you can do** stands in the test with the tools that keep it: change the line in both places, and name tools of that set. It also checks the tools of the review's test cases, the number of skills in the release notes and the longest texts OpenAI takes, and keeps prices, plans, subscriptions, trials, discounts and promotions out of the words the listing shows, which OpenAI's [guidelines](https://developers.openai.com/apps-sdk/app-submission-guidelines) forbid there and its scan flags: the listing says a project needs MCP access, and the server tells someone whose plan lacks it when they connect. A skill needs a name and a description, a line saying the person's own instructions come first, and no client named, since Cursor, Claude, ChatGPT and Codex load the same text.

## Build the ZIP

```bash
npm run build-chatgpt-plugin
```

This writes `build/chatgpt-plugin/oneuptime-chatgpt-plugin.zip`, with `plugin.json`, `mcp.json`, `assets/` and `skills/` at its root. This README stays out of it.

## What the submission needs besides the ZIP

- **A verified developer identity** for OneUptime, in the OpenAI Platform's [organization settings](https://platform.openai.com/settings/organization/general).
- **Domain verification.** When you connect the server, the portal shows a token that has to be served as plain text at `https://oneuptime.com/.well-known/openai-apps-challenge`. OneUptime does not serve that path. `oneuptime.com` is behind Cloudflare, so a Worker on that one route that returns the token is enough. On 2026-12-02 the portal showed the domain as verified.
- **A scan of the server** that finishes: see [The scan](#the-scan).
- **Reviewer credentials**, entered under **Review information** and never in the package: a dedicated OneUptime Cloud account that signs in with an email and a password alone (no two-factor sign-in, email already verified), in the demo project described below. See [The reviewer account](#the-reviewer-account).
- **A demo video** of the test cases running in ChatGPT with that account, at a URL reviewers can open. Enter it under **Review information**, or add it to `plugin.json` as `extensions["com.openai"].review.demo_recording_url`. See [Recording the demo video](#recording-the-demo-video).

## The scan

The portal's **MCPs** tab shows the tools the server lists at `https://oneuptime.com/mcp`, which is the `core` toolset, and what OpenAI's scan found in them. **Rescan OneUptime** scans again, for example after a deploy. It takes under a minute.

"Some checks could not finish" means the scan's own requests to the server failed. Read the app's `MCP transport error` log lines: each names the request's `contentType` and `userAgent`. The scan's requests come from `openai-mcp/1.0.0` and `Python/3.13 aiohttp/3.14.4`. The server used to refuse JSON-RPC labelled `text/plain` or `application/octet-stream` with 415, and that is how the scan labels some of it. [#11907](https://github.com/OneUptime/oneuptime/pull/11907) fixed that, in 18.2.0. One 415 a scan is still expected: before it reads the OAuth metadata at `/.well-known/oauth-protected-resource/mcp`, the scan sends a POST with no JSON-RPC in it.

The scan on 2026-12-02 finished with two findings that do not block a submission, both "This new tool definition needs further review before it can be published": `set_up_website_monitoring` and `set_up_service_monitor`. They are the only `core` tools that say a new monitor is billed at $1 a month on OneUptime Cloud's Free plan, which is likely what a person at OpenAI is asked to look at. Explain them in the note to the reviewers (see [Review information and submitting](#review-information-and-submitting)).

## The reviewer account

OpenAI's reviewers sign in as `demo+openai-review@oneuptime.com`, named OpenAI Reviewer. Each directory gets an account of its own, so one can be changed or shut down without touching another. Until 2026-12-02 the review form named `demo+ai-review@oneuptime.com`, the AI Directory Reviewer account, which is in the demo project too. Mail to these addresses goes to the `demo@oneuptime.com` inbox. To make an account, in the Admin Dashboard:

1. **Users → Create User**, with a name and the email and no password. OneUptime emails a link to set one.
2. Open the user, choose **Edit User** and turn on **Email Verified**. Two-factor authentication starts off. Leave it off.
3. **Projects → Add to Project**: the demo project, its **Owners** team, and **Accept the invitation automatically**.
4. **Authentication → Set Password**, at least 15 characters. A person types it and keeps it in the password manager. It goes in the portal and nowhere else.

Signing in as the reviewer replaces the account the browser is signed in to, the master admin included. Sign back in as the admin afterwards, or use another browser profile.

## The demo project the test cases expect

The reviewer signs in, chooses the demo project and allows read and write access, then runs the five positive test cases in `plugin.json`. The project needs:

- The Growth plan or higher (connecting an MCP client needs it), and no SSO requirement.
- The reviewer account on the project's Owners team, or on another team allowed to change incidents.
- Incidents created in the last 30 days, with different severities, at least one of them not resolved.
- Monitors, at least one of them not Operational: a manual monitor set to Offline or Degraded will do.
- A status page with a few resources, its MCP access left on (the default).

The third case acknowledges an incident and adds an internal note to it. Running it again acknowledges nothing new (an incident that is already acknowledged is left as it is) but adds another note.

The project is **AI Directory Review Demo**, on the Growth plan and trialing until 2028-11-15. Its four incidents were declared on 2026-11-17: INC-4 "Payments API is down" (Critical) and INC-3 (Major) are open, and INC-2 (Major) and INC-1 (Minor) are resolved. Its four manual monitors include Payments API, Offline, and Background jobs, Degraded, and its status page is Acme Shop Status. From 2026-12-17 those incidents are older than the fourth case's 30 days, so declare fresh ones before a review. The third case acknowledged INC-4 on 2026-12-02, so both open incidents are now Acknowledged.

## Recording the demo video

A plugin uploaded under ChatGPT's **Plugins → Add → Upload plugin archive** runs only in the ChatGPT desktop app: its card says "Open OneUptime (desktop only)". To record in a browser, add the server itself:

1. **Plugins → Add → Add custom MCP server**: name `OneUptime`, server URL `https://oneuptime.com/mcp`, authentication OAuth (ChatGPT finds the rest). Tick the risk notice, choose **Create as a plugin**, then **Connect OneUptime**.
2. OneUptime's **Connect an MCP client** page uses the account the browser is signed in to, so sign in as the reviewer first. Choose the demo project and **Read and write**, then **Authorize**.
3. In a new chat, hide the sidebar, which lists your own chats. Choose **+ → OneUptime**, and check that **Think** is on before each prompt: it was off again after every message. Without it, ChatGPT's default model listed resolved incidents as open in the first case and named no severities.
4. Run the five positive prompts in `plugin.json`, in one chat. ChatGPT's default plugin permission, **Allow low-risk tools**, made the third case's changes without asking, although both tools are annotated `destructiveHint: true`. For the approvals the test case describes, set the plugin to **Allow read-only tools** under **Settings → Plugins** first.
5. After the third case, open the incident in OneUptime: its feed shows the change to Acknowledged and the note.

Upload the video to YouTube as unlisted. The recording from 2026-12-02, 1:48 long, is https://youtu.be/X-shYCBmAvA. When it is no longer needed, delete the custom server from **Plugins → Personal**, and sign the browser back in as the admin.

## Review information and submitting

**Add review information**, on the plugin's page in the portal, opens five steps: Countries and translations, Reviewer credentials, Test cases, Negative test cases and Supporting content. The test cases and the release notes come from the ZIP and cannot be changed there.

- **Reviewer credentials**: **Username and password**; login URL `https://oneuptime.com/accounts/login`; tenant `AI Directory Review Demo`; the reviewer's email and password; and sign-in steps that say to sign in, then choose the project, **Read and write** and **Authorize** when ChatGPT connects.
- **Supporting content**: the video's link, under **Video walkthrough URL**.

Click **Save details**. **Next** moves to the next step and saves nothing, and a reload drops what was not saved. Once it is saved, **Add review information** leaves the page, and **⋯ → Edit review information** shows what was kept.

**Submit for review** asks OneUptime to confirm six things: OpenAI's Terms and Plugin Guidelines, the law of its industry, no money or crypto transfers and no trades, the rights to the third-party content and APIs it uses, suitability for people under 18, and nothing aimed at children under 13. It lists the scan's findings that do not block submission, and takes an optional note to the reviewers, **Additional Submission Context**. Say there why those findings are as they are.

## Where it stood on 2026-12-02

- Version 1.1.1 is the draft, and the server runs 18.2.0. The scan finishes, with the two findings above, and the domain is verified.
- The reviewer account, the demo video and the review information are in place, ready to submit.
- Since then, version 1.1.2 corrects what the listing says the plugin does (no changes to monitors, labels, announcements or scheduled maintenance) and how many skills it has. Upload its ZIP before the plugin is submitted.

## Updating the listing

Changes to the server's tools need no new ZIP: the directory picks them up from the server and checks them. A change to the listing, the test cases, the icons or a skill needs one: raise `version` in `plugin.json`, build the ZIP, and upload it to the existing plugin. OpenAI scans the skills of each upload, and its required scans must pass before the plugin can be submitted. See OpenAI's [submission guide](https://developers.openai.com/plugins/deploy/submission).

# Coding agent plugin

The plugin OneUptime lists for coding agents in [Cursor's Marketplace](https://cursor.com/marketplace), the [Claude directory](https://claude.ai/directory) and [Google Antigravity's Marketplace](https://antigravity.google/docs/marketplace). It contains the hosted MCP server, `https://oneuptime.com/mcp`, and eight skills: four setup and triage skills (adding OpenTelemetry, setting up monitors and a status page, investigating an incident, and using the CLI in scripts and CI) plus four closed-loop fix-and-verify skills (fixing a production exception, optimizing hot code from continuous profiles, triaging a deploy regression, and verifying any pull request in production). Cursor and Claude read a plugin from a public Git repository, not from an upload, and Antigravity installs one from there too, so this package builds a folder that becomes the root of one: [OneUptime/oneuptime-agent-plugin](https://github.com/OneUptime/oneuptime-agent-plugin). Each release that changes the plugin publishes it there, as the Terraform provider is published to its own repository. The listing's words, links and icon come from the ChatGPT plugin and are read from [`../ChatGPTPlugin/`](../ChatGPTPlugin/README.md) at build time, so the two listings stay the same.

| File          | What it holds                                                                                                                                                                                                                     |
| ------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `skills/`     | The eight skills, published as they are. The ChatGPT plugin's ZIP carries them too, for ChatGPT and Codex, so they name no client.                                                                                                |
| `LISTING.md`  | The plugin's README, which the Claude directory shows as the listing's description. Each `{{name}}` in it is filled from the ChatGPT listing: its first sentence, its list of what you can do, its starter prompts and its links. |
| `plugin.json` | What this plugin says differently from the ChatGPT listing: its `repository`, which is also where the release publishes it. Any other field set here replaces the ChatGPT listing's.                                              |
| `README.md`   | This file, for maintainers. It is left out of the build.                                                                                                                                                                          |

## Build the folder

```bash
npm run build-coding-agent-plugin
```

This writes `build/coding-agent-plugin/oneuptime/`. Given a path, it writes there instead: `npm run build-coding-agent-plugin -- ../oneuptime-agent-plugin`. It empties the folder first and keeps `.git`. It refuses a folder that is neither empty nor an earlier build. Every manifest carries the version in the repository's `VERSION` file, which is the release's. `--version 14.0.101` sets another.

| In the folder                             | Who reads it                                                                                                                    |
| ----------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `plugin.json`, `mcp.json`                 | Clients of the Agent Plugins 1.0.0 standard, Cursor among them. The server is `streamable-http`, with nothing but its address.  |
| `.cursor-plugin/plugin.json`              | Cursor. It adds the logo, which the standard's closed manifest has no field for, and points at `.mcp.json`.                     |
| `.claude-plugin/plugin.json`, `.mcp.json` | Claude. The manifest carries the directory's listing fields, and the server is `type: "http"`, the type the directory requires. |
| `.antigravity-plugin/plugin.json`         | Antigravity, instead of the root `plugin.json`. It adds the starter prompts, the logo and a shorter description.                |
| `mcp_config.json`                         | Antigravity. The same server, as a `serverUrl` alone: Antigravity finds the sign-in in the server's OAuth metadata.             |
| `skills/<name>/SKILL.md`                  | Every client.                                                                                                                   |
| `README.md`                               | Every directory. It is `LISTING.md`, filled in.                                                                                 |
| `LICENSE`, `NOTICE`                       | The repository's own, Apache-2.0.                                                                                               |
| `assets/logo.png`                         | The ChatGPT listing's 512 px icon.                                                                                              |
| `assets/antigravity-logo.svg`             | Antigravity. OneUptime's own icon, the Dashboard's tab icon, with a transparent margin of a tenth on every side.                |

Cursor's own `origin-apps` plugin, in [cursor/plugins](https://github.com/cursor/plugins), keeps the same three manifests in one folder.

The ChatGPT package's `mcp.json` cannot be reused as it is. It declares the sign-in under `extensions["com.openai"].auth`, which Agent Plugins 1.0.0 does not define, so a client that knows only the standard reads that server entry as invalid. These entries hold only the address. Claude Code and Cursor find the sign-in themselves, from the server's OAuth metadata (RFC 9728), and register as clients, which the server allows.

[`../Tests/CodingAgentPlugin.test.ts`](../Tests/CodingAgentPlugin.test.ts) runs the build and checks the folder. It checks the folder against the Agent Plugins schemas (copied in `../Tests/AgentPlugins/`), against the fields Cursor and Claude document, and against the Claude directory's automated checks. It checks each skill against the server: every tool it names, every JSON example against its tool's arguments, and each fact it states about OneUptime against the code that does it. [`Tests/Ops/CodingAgentPluginPackage.test.js`](../../../../../Tests/Ops/CodingAgentPluginPackage.test.js) checks the build script, and [`Tests/Ops/CodingAgentPluginRelease.test.js`](../../../../../Tests/Ops/CodingAgentPluginRelease.test.js) the release job and the publish script.

## How a release publishes it

`release.yml`'s `publish-coding-agent-plugin` job runs [`Scripts/MCP/PublishCodingAgentPlugin.sh`](../../../../../Scripts/MCP/PublishCodingAgentPlugin.sh) once the GitHub release is published, so a plugin never describes a release that is not out. It clones the repository `plugin.json` names, with the deploy key `CODING_AGENT_PLUGIN_DEPLOY_KEY`, and:

- builds the plugin at the version the repository already has, and stops if that is what is there: a release that changes nothing but the version pushes nothing. OneUptime releases about twice a day, and both directories look at every commit. The Claude directory scans each one, and Cursor reviews each update by hand.
- otherwise builds it at the release's version and pushes one commit to `main`, replacing everything in the repository but `.git`. The repository is generated: change the plugin here, never there.
- leaves a repository at a newer version alone, as a re-run of an older release would find it.

While the key is not set, the job is skipped with a notice, and the release goes on.

On 2026-11-02, `claude plugin validate` passed on the built folder, and `claude --plugin-dir <folder> mcp list` connected to `https://oneuptime.com/mcp`.

## Why the plugin needs a repository of its own

- The Claude directory stops validating a repository of 10,000 or more files and folders. This repository has about 38,000.
- Cursor reads a plugin from the root of a repository. To find one in a subfolder, it needs a `.cursor-plugin/marketplace.json` at the root.
- Both need the repository public. Cursor's docs say every plugin must be open source. Claude validates a private repository, but only lists a public one.

## What only a maintainer can do

1. **Create the repository.** Create the public repository `OneUptime/oneuptime-agent-plugin`, and leave it empty: no README, licence or `.gitignore`. The first publish creates `main`, and a repository that holds anything else is refused. For another name, change `repository` in this package's `plugin.json` first: the manifests and the publish both read it.

2. **Give the release a key to it.** Make a deploy key: `ssh-keygen -t ed25519 -N "" -C "release.yml: coding agent plugin" -f coding_agent_plugin_deploy_key`. Add `coding_agent_plugin_deploy_key.pub` to the repository's deploy keys with write access. In this repository's **Settings → Environments**, create `coding-agent-plugin-publish` and limit its deployment branches to `release`. Then give it the secret `CODING_AGENT_PLUGIN_DEPLOY_KEY`, the private key, and delete both files. The next release publishes the plugin. To publish before then, run the script from this repository's root with the key and the version of the last release:

   ```bash
   PACKAGE_VERSION="$(cat VERSION)" CODING_AGENT_PLUGIN_DEPLOY_KEY="$(cat coding_agent_plugin_deploy_key)" bash Scripts/MCP/PublishCodingAgentPlugin.sh
   ```

3. **Try it in both clients.** Cursor's checklist asks that a plugin was tested locally. Clone the repository to `../oneuptime-agent-plugin`, or build into that folder.

   - Claude Code: run `claude plugin validate ../oneuptime-agent-plugin`. Claude Code 2.1.281 and later accept the manifest's `icon`, `documentationUrl`, `supportUrl`, `privacyPolicyUrl` and `termsOfServiceUrl`. Earlier versions warn about each of them, and `--strict` fails on those warnings. Then start `claude --plugin-dir ../oneuptime-agent-plugin`, run `/mcp` to sign in, and ask "Which incidents are open in OneUptime right now?".
   - Cursor: copy the folder to `~/.cursor/plugins/local/oneuptime`, run **Developer: Reload Window**, and check under **Customize** that the eight skills and the `oneuptime` server load. Then sign in.

4. **Submit the MCP server to the Claude directory as a connector.** At [claude.ai/directory/manage](https://claude.ai/directory/manage), choose **Submit new**, then **MCP connector**, with `https://oneuptime.com/mcp`. Anthropic asks for this even when a plugin already uses the server. When one organization submits both, it can pair the two listings. [Submitting to the Claude directory](#submitting-to-the-claude-directory) goes through the form.

5. **Submit the plugin to the Claude directory.** Choose **Submit new**, then **Plugin bundle**, enter the repository, and choose **Validate**. The portal's checks go further than `claude plugin validate`: it checks the README, the licence and whether the name is free. Then answer the data handling and compliance steps, as [Submitting to the Claude directory](#submitting-to-the-claude-directory) describes. Submitting needs a paid Claude plan, and on Team or Enterprise, an Owner. The first organization to submit a repository folder holds its listing, so submit from the organization that should own it.

6. **Submit the plugin to Cursor.** At [cursor.com/marketplace/publish](https://cursor.com/marketplace/publish), submit the repository's link. The Cursor team reviews every plugin and every update by hand. Its docs call the Marketplace the place for official plugins and point community plugins and MCP servers to [cursor.directory](https://cursor.directory). If the form does not take a vendor's plugin, ask Cursor rather than listing it there.

7. **After the listings go live.** In the Claude portal, set up the GitHub push webhook, or leave the scheduled check, and pair the plugin with the connector. Leave the tracked branch as `main`, which each release pushes to.

Some things can hold a version for an Anthropic reviewer: not a refusal, but a wait. `use-oneuptime-cli` shows a CI job that gives the CLI `ONEUPTIME_API_KEY` from the pipeline's secrets, and the directory's checklist holds a plugin that sends a credential from the user's environment to a server. A person reviews every new listing anyway. If asked, the reason is that the CLI exists for pipelines, where a secret store is where the key belongs.

## Submitting to the Claude directory

Both forms are at [claude.ai/directory/manage](https://claude.ai/directory/manage), under **Submit new**, and both need a paid Claude plan: a Free account sees "Directory submissions need a paid plan". On 2026-12-02 `claude-marketplace@oneuptime.com` was on the Free plan, so both listings were submitted from a team member's Ultra account, and they belong to that account's organization.

### The connector form

The form keeps its answers only in its browser tab until it is submitted. Closing the tab loses them.

1. **Source**: choose the OneUptime connector already added to the account, or **Add custom connector** with the name `OneUptime`, the URL `https://oneuptime.com/mcp`, **Sign in now** and **Use Claude's published identity**. Adding it signs in to OneUptime. Use the reviewer account in the demo project ([`../ChatGPTPlugin/README.md`](../ChatGPTPlugin/README.md#the-reviewer-account)), never a master admin, whose token the connector would keep. The portal then detects "no sign-in required", because the server answers `initialize` and `tools/list` without credentials. Set **Authentication requirement** to **Always required**, add **OAuth sign-in**, and choose **Client ID Metadata Document**: every tool that reads or changes a project acts as the person who signed in.
2. **Content**: the tools, read live from the server: 41 read-only and 16 that write, in the default listing. Every tool needs `annotations.title` as well as its `title`. Until [#12013](https://github.com/OneUptime/oneuptime/pull/12013) reaches oneuptime.com, all 57 show "Missing title annotation".
3. **Listing**: the name `OneUptime` (a blank slug becomes `oneuptime`, and is permanent), a one-liner and a description taken from the ChatGPT listing, the categories Data & Analytics and Development tools, the author OneUptime at `https://oneuptime.com`, the site's favicon as the icon, and the ChatGPT listing's documentation, support and privacy links. The description says Claude where the ChatGPT one says ChatGPT, and leaves out "it asks you before every change": whether Claude asks depends on each person's and organization's settings.
4. **Test & launch**: three use cases, with the first three ChatGPT test prompts as examples, the prerequisites (a OneUptime Cloud project that includes MCP access), and **Read and write**. Reviewers see this step, and the listing does not. "I have run every tool" is optional.
5. **Data handling**: **We own the API**, no personal health data, no sponsored content.
6. **Compliance**: the company, OneUptime, and seven acknowledgements. One says tool descriptions hold no instructions about other tools. 37 of the 57 point at a tool of the same server, such as "Fields and operators: oneuptime_describe_resource." Anthropic's [review criteria](https://claude.com/docs/connectors/building/review-criteria) reject descriptions that send Claude to software the user did not ask for, interfere with other tools, or hide instructions, and these do none of that. Say so in **Additional notes** if a reviewer asks.
7. **Review and submit**.

The portal takes no credentials and no video. A connector is listed as a Community connector after an automatic scan. If Anthropic escalates it to Verified review, a reviewer asks by email for test access: give them a reviewer account in the demo project.

### The plugin form

1. **Source**: the repository, then **Validate**. GitHub has to be connected for the Claude organization first, with an account that can push to the repository. On 2026-12-02 validation passed at `main` @ `cfe2ead` (version 17.3.0) with five warnings, none blocking: the listing fields in `.claude-plugin/plugin.json` that only the directory reads, and the icon, which the portal would rather find at `.claude-plugin/icon.png`. **Auto-publish passing versions** is on by default, so a later version that passes the scan goes live without **Publish**.
2. **Content**: four skills and one MCP server, shown as unregistered until the connector is listed.
3. **Listing**: read from the manifest and the README. Change those, not the form.
4. **Data handling**: reads and stores personal data (the people on incidents and on-call, and the emails and phone numbers `invite_people` and `set_how_to_reach_me` save); skills send data elsewhere, as the README's "What the plugin runs, sends and fetches" lists; data kept longer than 30 days; not meant for people under 18.
5. **Compliance**: a contact email and four confirmations.
6. **Submit**. **Save and exit** keeps a draft in Submissions instead.

### Where it stood on 2026-12-02

- The plugin bundle's scan passed, and its publish request waits for an Anthropic reviewer.
- The connector is in review. It was submitted before #12013 reached oneuptime.com, so its tools still showed the 57 title suggestions.

## What the docs said on 2026-11-02

The earlier notes held, with these additions:

- **Cursor**: a plugin is a public Git repository, submitted at cursor.com/marketplace/publish and reviewed by hand, each update too. "All plugins must be open source." Cursor loads Agent Plugins (root `plugin.json`) and Cursor Plugins (`.cursor-plugin/plugin.json`), and says nothing about which wins when a folder has both. Skills are `skills/<name>/SKILL.md`, and a skill's `name` must match its folder. Its checklist also asks for a `README.md` that documents usage and configuration, a logo referenced by a relative path, and Agent Plugins that conform to the standard's schemas.
- **Claude**: a plugin bundle is submitted from a GitHub repository at claude.ai/directory/manage, where the remote MCP server is submitted on its own as a connector. The README must have at least 40 words, not counting code blocks, and a licence must be a `LICENSE` file or the manifest's `license`. `claude plugin validate` checks only that the files are well-formed. Skills cannot be submitted on their own. The checklist also lists a folder with skills and no manifest as "listed for Claude Code only".

## Antigravity

[Google Antigravity](https://antigravity.google/docs/build-plugins), the agent IDE, app and CLI, reads the same folder. It loads `.antigravity-plugin/plugin.json` instead of the root `plugin.json`, the skills from `skills/`, and the server from `mcp_config.json`, which it names `oneuptime_oneuptime` (`<plugin>_<server>`). It skips the other clients' `mcp.json` and `.mcp.json`. When it packages a plugin for its Marketplace, it makes `.antigravity-plugin/plugin.json` the root `plugin.json`.

`../Tests/CodingAgentPlugin.test.ts` holds the manifest to Antigravity's published schema, copied in [`../Tests/Antigravity/`](../Tests/Antigravity/README.md), and to what the Marketplace asks of a listing. That is a kebab-case `name`, and `displayName`, `description`, `version`, `logo`, `suggestedPrompts` and `author`, with `README.md` and the logo in the folder. Its description is the ChatGPT listing's sentence without "from ChatGPT", 151 characters, as the Marketplace recommends 120 to 160. Its starter prompts are the ChatGPT listing's three.

The logo is `assets/antigravity-logo.svg`. Antigravity shows a logo as it is, on light and dark pages, and asks for a square of at least 128 px with about a tenth of it transparent on every side. The ChatGPT icon fills its square and is not transparent anywhere. So the build takes OneUptime's own icon, [`favicons/oneuptime-up-v1.svg`](../../../../Common/Server/Static/Brand/README.md), whose rounded dark square keeps the mark legible on both, and widens its view by an eighth of its side each way.

Sign-in needs nothing in the plugin. Antigravity reads the server's OAuth metadata and signs in by itself:

- Its App, CLI and IDE use its Client ID Metadata Document, `https://antigravity.google/oauth/client-metadata.json`, with the callback `https://antigravity.google/oauth-callback`. OneUptime's metadata says it reads such documents. An IDE older than 2.6.0 registers a client called "Google Antigravity" with the same callback instead.
- Its Remote Agents register a client called "Google Antigravity Remote", with the callback `https://antigravity.google.com/oauth/callback`. OneUptime's registration takes any https callback, so neither address needs allowing.

`../Tests/OAuth/` pins both: the document in `RealWorldClientFixtures.ts`, the registrations in `RegistrationEndpoint.test.ts`, and each sign-in through to a tool call in `OAuthFlow.test.ts`.

### Validate it

With the [Antigravity CLI](https://antigravity.google/docs/plugins#cli-shell-subcommands-agy-plugin) installed, build the folder and run:

```bash
agy plugin validate --strict build/coding-agent-plugin/oneuptime
```

On 2026-12-02, `agy` 1.5.19 found nothing wrong in Antigravity's own files. It warned about three files it does not read: `.mcp.json`, `mcp.json`, and the root `plugin.json` that `.antigravity-plugin/plugin.json` replaces. Those warnings make `--strict` exit 1. Antigravity's docs expect them in a folder that serves several clients, and neither `agy plugin install` nor the Marketplace stops on them. `Tests/Ops/CodingAgentPluginPackage.test.js` runs the validator where `agy` is installed and fails on any other finding. Once the repository is published, `agy plugin validate https://github.com/OneUptime/oneuptime-agent-plugin` checks what is there.

### What only a maintainer can do for Antigravity

1. **Try it in Antigravity.** Install the built folder with `agy plugin install build/coding-agent-plugin/oneuptime`, or the published one with `agy plugin install https://github.com/OneUptime/oneuptime-agent-plugin`. Then check `agy plugin list`. In the Antigravity App, under **Customizations → Installed**, the plugin's page shows three starter prompts, eight skills and one MCP server. Under **MCP Servers**, choose **Authenticate** next to it and sign in to OneUptime in the browser. Choose a project and access, then paste the code Antigravity's page shows into **Enter authorization code**. Ask "Which incidents are open in OneUptime right now?". Do the same from a Remote Agent, which signs in from `antigravity.google.com`. Remove it afterwards with `agy plugin uninstall oneuptime`.

2. **Submit it.** Send the [Antigravity Marketplace partner intake form](https://forms.gle/2EX5RFYPoJe1UgxR9). On 2026-12-02, the form, "Antigravity Plugin Interest Form", asked for:

   - an email address;
   - the company's name, website and primary contact, with their email;
   - a public support email or helpdesk URL, such as `https://oneuptime.com/support`;
   - the plugin's description and its documentation URL.

   It has no field for the repository, so give `https://github.com/OneUptime/oneuptime-agent-plugin` as the documentation URL, or name it in the description. The form says Google follows up if it has questions.

3. **Once it is listed.** A partner plugin installs with `agy plugin install oneuptime@antigravity-plugins-partners`, and `antigravity://plugin/oneuptime?marketplace=antigravity-plugins-partners` opens its page in the Antigravity App. Antigravity's docs do not say how the Marketplace picks up a new version of a partner plugin. Ask when Google follows up.

## Updating the plugin

Change the skills, `LISTING.md` or the ChatGPT listing here, and merge. The next release publishes the change at its own version. A skill reaches ChatGPT and Codex only in a new ChatGPT ZIP: raise `version` in `../ChatGPTPlugin/plugin.json`, then build and upload it as its README says. The Claude directory scans the new commit and publishes it as its publish setting says, and Cursor reviews it. A change to the server's tools needs nothing, unless a core setup/triage skill names a tool the server no longer lists in the default `core` toolset or a closed-loop skill names a tool missing from `core,sre,closed-loop` (`../Tools/Toolsets.ts`): then `../Tests/CodingAgentPlugin.test.ts` fails until the skill or toolset is changed too.

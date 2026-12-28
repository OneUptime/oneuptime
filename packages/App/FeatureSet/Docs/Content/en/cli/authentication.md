# Authentication

Every request the CLI sends carries an API key of your project. Save keys once with `oneuptime login`, one context for each environment, or hand them to a command in flags or environment variables, as scripts do. This page shows each way, and which one a command uses when there are several.

:::cards
- [Log in](#log-in): Save an API key and your OneUptime's address.
- [Contexts](#contexts): A saved login for each project or environment, and switching between them.
- [Which credentials a command uses](#which-credentials-a-command-uses): Flags first, then environment variables, then contexts.
- [Troubleshooting](#troubleshooting): No credentials found, invalid keys and refusals.
:::

## Before you begin

You need an API key of your project. Create one in **Project Settings → Advanced → API Keys** with **Create API Key**, and give it the access your commands need: see [Create an API key](/docs/api-reference/api-reference#create-an-api-key). A key does what its permissions allow, so a key that may only read records can list and read them, but not change them.

On OneUptime Cloud, API keys work only while the project is on the **Growth** plan or above. Below it, every command answers `API error (402)` with a message that names the plan, until the project is upgraded; then the same key works again. See [API keys and SCIM below their plan](/docs/api-reference/api-reference#api-keys-and-scim-below-their-plan).

## Log in

`oneuptime login` saves an API key and your OneUptime's address as a context, and makes it the current context:

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argument or option | What it is |
| --- | --- |
| `[api-key]` | An API key of your project (omit to prompt securely, use `--api-key-stdin` or set `ONEUPTIME_API_KEY`) |
| `[instance-url]` | Your OneUptime's address: `https://oneuptime.com`, or your own server's, such as `https://oneuptime.example.com` |
| `--context-name <name>` | The name to save the context under. Default: `default` |
| `--api-key-stdin` | Read the API key from standard input |
| `--skip-verify` | Save credentials without validating them against OneUptime |

For example, a context named `production`:

```bash
oneuptime login <api-key> https://oneuptime.com --context-name production
```

It answers `Logged in successfully. Context "production" is now active.` A slash at the end of the address is removed, and logging in again under the same name replaces that context.

> [!NOTE]
> `login` checks the key against OneUptime before saving it, unless `--skip-verify` is given. In a terminal, omit `[api-key]` to enter it at a hidden prompt, or pipe it with `--api-key-stdin`.

## Contexts

A context is a saved login: a name, an address and an API key. Save one for each project or environment, then choose one for all the commands that follow, or for a single command.

:::steps
### Save a context for each environment

```bash
oneuptime login <production-api-key> https://oneuptime.com --context-name production
oneuptime login <staging-api-key> https://oneuptime.example.com --context-name staging
```

Each login makes its context the current one, so `staging` is current now.

### List them

```bash
oneuptime context list
```

```text
┌───┬────────────┬───────────────────────────────┐
│   │ Name       │ URL                           │
├───┼────────────┼───────────────────────────────┤
│   │ production │ https://oneuptime.com         │
├───┼────────────┼───────────────────────────────┤
│ * │ staging    │ https://oneuptime.example.com │
└───┴────────────┴───────────────────────────────┘
```

The `*` marks the current context. API keys are never listed.

### Switch to another context

```bash
oneuptime context use production
```

It answers `Switched to context "production".` and the commands that follow use it.

### Use a context for one command

```bash
oneuptime incident list --context staging
```

The current context stays as it was.
:::

| Command | What it does |
| --- | --- |
| `oneuptime context list` | Lists the saved contexts; `*` marks the current one. With `-o json`, each context's `name`, `apiUrl` and `isCurrent`, never its key |
| `oneuptime context use <name>` | Makes a saved context the current one |
| `oneuptime context current` | Shows the current context's name, URL and API key, with all but the first four and last four characters of the key hidden |
| `oneuptime context delete <name>` | Deletes a saved context. If it was the current one, the first context left becomes current |

## Which credentials a command uses

A command needs an API key and a URL. It takes each of the two from the first of these places that has it:

```mermaid title="Where a command finds its API key and its URL"
flowchart TB
    F["1. Flags on the command:<br/>--api-key and --url"] --> E["2. Environment variables:<br/>ONEUPTIME_API_KEY<br/>and ONEUPTIME_URL"]
    E --> N["3. The context named<br/>with --context"]
    N --> C["4. The current context"]
    C --> X["Not found anywhere:<br/>the command stops"]
```

So you can mix them: an API key from an environment variable with the URL of the current context, for example. Environment variables suit scripts and CI jobs, which have no saved contexts:

:::tabs
@tab Linux
```bash
export ONEUPTIME_API_KEY=<api-key>
export ONEUPTIME_URL=https://oneuptime.com
oneuptime incident list
```
@tab macOS
```bash
export ONEUPTIME_API_KEY=<api-key>
export ONEUPTIME_URL=https://oneuptime.com
oneuptime incident list
```
@tab Windows
```powershell
$env:ONEUPTIME_API_KEY = "<api-key>"
$env:ONEUPTIME_URL = "https://oneuptime.com"
oneuptime incident list
```
:::

Flags come before everything else, for one command:

```bash
oneuptime --api-key <api-key> --url https://oneuptime.com incident list
```

> [!WARNING]
> A key given as a flag lands in your shell history, and other users of the machine can see it in the process list. On a shared machine, use a context or an environment variable instead.

## Check what the CLI will use

`oneuptime whoami` shows the URL and the API key the next command will use, and the context they come from:

```bash
oneuptime whoami
```

```text
URL:     https://oneuptime.com
API Key: 4f1c****0a13
Context: production
```

Only the first four and the last four characters of the key are shown. The `Context` line appears only when the URL and the key are that context's own, not values a flag or an environment variable replaced. On its own, `whoami` reads your settings without calling OneUptime: it shows what a command will send, not whether OneUptime accepts it. With nothing saved or set, it answers:

```text
Not authenticated. Run `oneuptime login` to authenticate.
```

`--check` asks OneUptime as well. It adds the key's project, your OneUptime's version and the CLI's, and when the two versions differ, the command that installs the CLI of your OneUptime's version. A key that OneUptime refuses stops it with exit code `2`:

```bash
oneuptime whoami --check
```

## The configuration file

`oneuptime login` saves contexts in `~/.oneuptime/config.json`, in your home folder (`%USERPROFILE%\.oneuptime\config.json` on Windows). The CLI creates it so that only your user can read and write it (mode `0600`):

```json title="~/.oneuptime/config.json"
{
  "currentContext": "production",
  "contexts": {
    "production": {
      "name": "production",
      "apiUrl": "https://oneuptime.com",
      "apiKey": "<api-key>"
    },
    "staging": {
      "name": "staging",
      "apiUrl": "https://oneuptime.example.com",
      "apiKey": "<api-key>"
    }
  }
}
```

The file holds the API keys as they are: keep it out of shared folders, backups and repositories. To log out of one context, delete it with `oneuptime context delete <name>`; to log out of all of them, delete the file. A key that may have leaked stays valid until you delete it in OneUptime, in **Project Settings → Advanced → API Keys**.

Output formats and list sizes are not saved here: give `-o` and `--limit` to each command.

## Troubleshooting

:::details No credentials found
`Authentication error: No credentials found.` means no flag, environment variable or saved context gave the command its API key and URL. Run `oneuptime login`, or set both `ONEUPTIME_API_KEY` and `ONEUPTIME_URL`. The command exits with code `2`.
:::

:::details API error (400): Invalid API Key
The key is not an API key of OneUptime, has expired, or was reset. Find it in **Project Settings → Advanced → API Keys** by how it ends, and check its **Expires** date. A key you no longer have cannot be shown again: reset it on its page, and log in again under the same context name with the new one. The command exits with code `2`.
:::

:::details API error (402): API keys need the Growth plan
On OneUptime Cloud, the project is below the **Growth** plan, so its API keys stopped working. Upgrade the project, and the same key works again: nothing to change in the CLI.
:::

:::details API error (422): You do not have permission to read incidents
The key's permissions do not reach what the command asks for. Give the key a role or a permission on its page in **Project Settings → Advanced → API Keys**: the message names the permissions that would let the request in.
:::

:::details Context "staging" does not exist
No context of that name is saved. `oneuptime context list` shows the names there are.
:::

:::details whoami shows another URL or key than the context has
An environment variable or a flag replaces the context's value. `env | grep ONEUPTIME` shows the variables that are set, and `unset ONEUPTIME_API_KEY ONEUPTIME_URL` goes back to your contexts.
:::

:::details Request failed to the address
`Error: Request failed to https://...` means the CLI could not reach OneUptime at that address. Check the URL with `oneuptime whoami`: it is the address you open OneUptime at, with `https://`, such as `https://oneuptime.com`.
:::

:::details The address answered, but not as OneUptime does
`Error: https://... answered with a web page, not as OneUptime does.` means that something else answered the command: another web site, or a proxy in front of OneUptime that asks for a sign-in first. OneUptime never saw the command, so nothing was saved, changed or deleted, and the exit code is `1`. Check the URL with `oneuptime whoami`. If a proxy asks for a sign-in, let the CLI's requests through without one: the key in them says who sent them. With `API error (502)`, `(503)` or `(504)` before the address, a proxy in front of OneUptime got no answer from it: OneUptime may be starting or stopped. Try again in a minute.
:::

:::details The server's certificate was not accepted
`Error: Request failed to https://... The server's certificate was not accepted` means the CLI does not trust the certificate the server showed: often one your company's own certificate authority signed, or one a proxy that inspects TLS shows. Put the authority's certificate in a PEM file and set `NODE_EXTRA_CA_CERTS` to its path: the CLI trusts it beside the system's certificates. `NODE_TLS_REJECT_UNAUTHORIZED=0` turns the check off, which you should do only to try something out. The file may also hold the server's own certificate, where the server signed that itself. The error says it too when the certificate has expired or is for another name.
:::

## Next steps

:::cards
- [Resource Operations](/docs/cli/resource-operations): List, read, create, change, delete and count records.
- [Scripting & CI/CD](/docs/cli/scripting): Give a pipeline its key in environment variables.
- [OneUptime API Reference](/docs/api-reference/api-reference): What an API key may do, and what each answer means.
:::

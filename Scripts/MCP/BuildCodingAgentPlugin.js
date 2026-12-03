#!/usr/bin/env node

/*
 * Builds the plugin OneUptime lists for coding agents, in Cursor's Marketplace,
 * the Claude directory and Google Antigravity's Marketplace: its hosted MCP
 * server and the skills in packages/App/FeatureSet/MCP/CodingAgentPlugin. The
 * directories read a Git repository rather than an upload, so what this writes
 * is a folder, ready to be the root of one. The package's README says what
 * else a listing needs.
 *
 * The listing is the ChatGPT plugin's. Its words, links and icon are read from
 * ChatGPTPlugin/ here, so the two listings cannot drift apart. plugin.json in
 * the package holds what this plugin says differently: the repository it is
 * published to. Its version is the release's: the repository's VERSION file,
 * or the one --version names. Scripts/MCP/PublishCodingAgentPlugin.sh builds
 * it into that repository at each release that changes it.
 *
 * One folder serves every client, each reading its own files:
 *
 *   plugin.json, mcp.json                Agent Plugins 1.0.0
 *   .cursor-plugin/plugin.json           Cursor, for what the standard's closed
 *                                        manifest has no field for: the logo
 *   .claude-plugin/plugin.json, .mcp.json  Claude
 *   .antigravity-plugin/plugin.json,     Antigravity, which reads its own
 *   mcp_config.json,                     manifest before the root one, and a
 *   assets/antigravity-logo.svg          logo with a transparent margin
 *
 * The ChatGPT package's mcp.json cannot be copied: it declares the sign-in
 * under extensions["com.openai"], which a client that only knows the base
 * format reads as an invalid server. These entries are a plain address, and
 * each client finds the sign-in itself, from the server's OAuth metadata.
 *
 * Usage: npm run build-coding-agent-plugin [-- [--version <version>] [<output-directory>]]
 *   default version: the repository's VERSION file
 *   default output: build/coding-agent-plugin/oneuptime
 */

"use strict";

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const MCP_DIRECTORY = path.join(REPO_ROOT, "packages/App/FeatureSet/MCP");
const PACKAGE_DIRECTORY = path.join(MCP_DIRECTORY, "CodingAgentPlugin");
const CHATGPT_DIRECTORY = path.join(MCP_DIRECTORY, "ChatGPTPlugin");

// OneUptime's own icon: the Dashboard's browser tab and the Upbound listing.
const BRAND_ICON = path.join(
  REPO_ROOT,
  "packages/Common/Server/Static/Brand/favicons/oneuptime-up-v1.svg",
);

const ICON = "assets/logo.png";
const ANTIGRAVITY_LOGO = "assets/antigravity-logo.svg";
const ANTIGRAVITY_SCHEMA = "https://antigravity.google/schemas/v1/plugin.json";

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

// Fails the build rather than ship a listing that still says ChatGPT.
function replaceOrFail(text, from, to) {
  if (!text.includes(from)) {
    throw new Error(`The ChatGPT listing no longer says "${from}".`);
  }

  return text.replace(from, to);
}

// A section of the ChatGPT listing's long description, between two headings.
function sectionOf(longDescription, from, to) {
  const start = longDescription.indexOf(from);
  const end = longDescription.indexOf(to);

  if (start === -1 || end === -1 || end < start) {
    throw new Error(`The ChatGPT listing has no "${from}" section.`);
  }

  return longDescription.slice(start + from.length, end).trim();
}

/*
 * The manifest fields every client's manifest shares. plugin.json in the
 * package comes last, so it can replace any of them.
 */
function readSharedFields(version) {
  const chatGptManifest = readJson(path.join(CHATGPT_DIRECTORY, "plugin.json"));
  const ownFields = readJson(path.join(PACKAGE_DIRECTORY, "plugin.json"));

  return {
    name: chatGptManifest.name,
    version,
    description: replaceOrFail(
      chatGptManifest.description,
      "from ChatGPT",
      "from your coding agent",
    ),
    author: chatGptManifest.author,
    homepage: chatGptManifest.homepage,
    repository: chatGptManifest.repository,
    license: chatGptManifest.license,
    keywords: chatGptManifest.keywords,
    ...ownFields,
  };
}

function readListing() {
  return readJson(path.join(CHATGPT_DIRECTORY, "plugin.json")).extensions[
    "com.openai"
  ].interface;
}

// The one server of the ChatGPT package, and the name it goes by.
function readServer() {
  const servers = readJson(path.join(CHATGPT_DIRECTORY, "mcp.json")).mcpServers;
  const [name, server] = Object.entries(servers)[0];

  return { name, url: server.url };
}

function agentPluginsManifest(shared) {
  return {
    $schema: readJson(path.join(CHATGPT_DIRECTORY, "plugin.json")).$schema,
    ...shared,
  };
}

function cursorManifest(shared, listing) {
  // Cursor's manifest gives an author a name and an email, and nothing more.
  const { name, email } = shared.author;

  return {
    ...shared,
    displayName: listing.displayName,
    author: { name, email },
    logo: ICON,
    // The entry Cursor Plugins read: the standard's, in mcp.json, has a $schema.
    mcpServers: "./.mcp.json",
  };
}

function claudeManifest(shared, listing) {
  return {
    ...shared,
    displayName: listing.displayName,
    icon: `./${ICON}`,
    documentationUrl: shared.homepage,
    supportUrl: listing.supportURL,
    privacyPolicyUrl: listing.privacyPolicyURL,
    termsOfServiceUrl: listing.termsOfServiceURL,
  };
}

function agentPluginsMcpConfig(server) {
  return {
    $schema: readJson(path.join(CHATGPT_DIRECTORY, "mcp.json")).$schema,
    mcpServers: {
      [server.name]: { type: "streamable-http", url: server.url },
    },
  };
}

function claudeMcpConfig(server) {
  return {
    mcpServers: { [server.name]: { type: "http", url: server.url } },
  };
}

/*
 * Antigravity reads .antigravity-plugin/plugin.json before the root
 * plugin.json (https://antigravity.google/docs/build-plugins), and its schema
 * is closed. Its Marketplace asks for a description of 120 to 160 characters,
 * which the ChatGPT listing's is once it names no client, and shows the
 * listing's starter prompts as chips. An author's url must be https.
 */
function antigravityManifest(shared, listing) {
  const { name, url } = shared.author;

  return {
    $schema: ANTIGRAVITY_SCHEMA,
    name: shared.name,
    displayName: listing.displayName,
    description: replaceOrFail(
      readJson(path.join(CHATGPT_DIRECTORY, "plugin.json")).description,
      " from ChatGPT",
      "",
    ),
    version: shared.version,
    logo: ANTIGRAVITY_LOGO,
    suggestedPrompts: listing.defaultPrompt,
    author: { name, url },
    homepage: shared.homepage,
    repository: shared.repository,
    license: shared.license,
    keywords: shared.keywords,
  };
}

/*
 * Antigravity loads a plugin's servers from mcp_config.json only, and names
 * each <plugin>_<server>. The address is all it needs: it signs in by itself,
 * from the server's OAuth metadata.
 */
function antigravityMcpConfig(server) {
  return {
    mcpServers: { [server.name]: { serverUrl: server.url } },
  };
}

/*
 * Antigravity shows a logo as it is, on a light page or a dark one, and asks
 * for a square of at least 128 px with about a tenth of it transparent on
 * every side. The ChatGPT listing's icon fills its square, which ChatGPT
 * rounds itself. So Antigravity gets OneUptime's own icon, whose rounded dark
 * square keeps the mark legible on both, with its view widened by an eighth
 * of its side each way: the square then fills the middle eight tenths.
 */
function antigravityLogo() {
  const icon = fs.readFileSync(BRAND_ICON, "utf8");
  const match = icon.match(
    /^<svg xmlns="http:\/\/www\.w3\.org\/2000\/svg" viewBox="0 0 (\d+(?:\.\d+)?) \1">/,
  );

  if (!match) {
    throw new Error(
      `${path.relative(REPO_ROOT, BRAND_ICON)} no longer opens with a square viewBox at 0 0.`,
    );
  }

  const side = Number(match[1]);
  const margin = side / 8;

  return icon.replace(
    match[0],
    `<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="${-margin} ${-margin} ${side + 2 * margin} ${side + 2 * margin}">`,
  );
}

/*
 * The README a directory shows as the listing: LISTING.md, with the ChatGPT
 * listing's words where it has a {{name}}. README.md in the package is for
 * maintainers and stays out, as the ChatGPT package's does.
 */
function renderReadme(shared, listing, server) {
  const longDescription = listing.longDescription;
  const values = {
    intro: longDescription.slice(0, longDescription.indexOf(".") + 1),
    capabilities: sectionOf(
      longDescription,
      "What you can do:",
      "Who it is for:",
    ),
    prompts: listing.defaultPrompt
      .map((prompt) => {
        return `- ${prompt}`;
      })
      .join("\n"),
    serverUrl: server.url,
    homepage: shared.homepage,
    supportURL: listing.supportURL,
    privacyPolicyURL: listing.privacyPolicyURL,
    termsOfServiceURL: listing.termsOfServiceURL,
  };

  const template = fs.readFileSync(
    path.join(PACKAGE_DIRECTORY, "LISTING.md"),
    "utf8",
  );

  return template.replace(/\{\{(\w+)\}\}/g, (placeholder, key) => {
    if (!(key in values)) {
      throw new Error(`LISTING.md names nothing called ${placeholder}.`);
    }

    return values[key];
  });
}

function isEarlierBuild(directory) {
  try {
    return (
      readJson(path.join(directory, ".claude-plugin/plugin.json")).name ===
      readJson(path.join(CHATGPT_DIRECTORY, "plugin.json")).name
    );
  } catch {
    return false;
  }
}

/*
 * Starts the output from nothing, so a file the package no longer has does
 * not stay behind. A clone of the plugin's repository keeps its .git, which is
 * how a maintainer updates it, and a folder that is neither empty nor an
 * earlier build is left alone: this deletes what it finds.
 */
function prepareOutput(output) {
  fs.mkdirSync(output, { recursive: true });

  const entries = fs.readdirSync(output).filter((entry) => {
    return entry !== ".git";
  });

  if (entries.length > 0 && !isEarlierBuild(output)) {
    throw new Error(
      `${output} is not empty and is not an earlier build of this plugin: nothing was written.`,
    );
  }

  for (const entry of entries) {
    fs.rmSync(path.join(output, entry), { recursive: true });
  }
}

/*
 * The version every manifest carries: the one --version names, or the
 * release this repository is at. Clients and the Claude directory read it to
 * tell one release of the plugin from the next.
 */
function resolveVersion(requested) {
  const version =
    requested ||
    fs.readFileSync(path.join(REPO_ROOT, "VERSION"), "utf8").trim();

  if (!/^\d+\.\d+\.\d+$/.test(version)) {
    throw new Error(
      `The plugin's version must be major.minor.patch, such as 14.0.100, not "${version}".`,
    );
  }

  return version;
}

// [--version <version>] [<output-directory>], in either order.
function parseArguments(argv) {
  const options = { version: undefined, output: undefined };

  for (let index = 0; index < argv.length; index++) {
    const argument = argv[index];

    if (argument === "--version") {
      options.version = argv[index + 1];
      index++;

      if (!options.version) {
        throw new Error("--version needs a version, such as 14.0.100.");
      }
    } else if (argument.startsWith("-")) {
      throw new Error(`Unknown option ${argument}.`);
    } else if (options.output === undefined) {
      options.output = argument;
    } else {
      throw new Error(`Give one output directory, not also ${argument}.`);
    }
  }

  return options;
}

function resolveOutput(argument) {
  if (!argument) {
    return path.join(REPO_ROOT, "build/coding-agent-plugin/oneuptime");
  }

  /*
   * A relative path is relative to where the command was typed. npm runs the
   * script from the repository root and keeps that place in INIT_CWD.
   */
  return path.resolve(process.env.INIT_CWD || process.cwd(), argument);
}

function build(output, version) {
  const shared = readSharedFields(version);
  const listing = readListing();
  const server = readServer();

  prepareOutput(output);

  const write = (relativePath, content) => {
    const file = path.join(output, relativePath);

    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
  };
  const writeJson = (relativePath, value) => {
    write(relativePath, `${JSON.stringify(value, null, 2)}\n`);
  };

  writeJson("plugin.json", agentPluginsManifest(shared));
  writeJson("mcp.json", agentPluginsMcpConfig(server));
  writeJson(".cursor-plugin/plugin.json", cursorManifest(shared, listing));
  writeJson(".claude-plugin/plugin.json", claudeManifest(shared, listing));
  writeJson(".mcp.json", claudeMcpConfig(server));
  writeJson(
    ".antigravity-plugin/plugin.json",
    antigravityManifest(shared, listing),
  );
  writeJson("mcp_config.json", antigravityMcpConfig(server));
  write("README.md", renderReadme(shared, listing, server));
  write("LICENSE", fs.readFileSync(path.join(REPO_ROOT, "LICENSE")));
  write("NOTICE", fs.readFileSync(path.join(REPO_ROOT, "NOTICE")));
  write(ICON, fs.readFileSync(path.join(CHATGPT_DIRECTORY, ICON)));
  write(ANTIGRAVITY_LOGO, antigravityLogo());

  // The directory blocks a plugin that holds macOS's folder settings.
  fs.cpSync(
    path.join(PACKAGE_DIRECTORY, "skills"),
    path.join(output, "skills"),
    {
      recursive: true,
      filter: (source) => {
        return path.basename(source) !== ".DS_Store";
      },
    },
  );
}

function main() {
  const options = parseArguments(process.argv.slice(2));
  const version = resolveVersion(options.version);
  const output = resolveOutput(options.output);

  build(output, version);

  // eslint-disable-next-line no-console
  console.log(`Built ${output} at version ${version}`);
}

try {
  main();
} catch (error) {
  // eslint-disable-next-line no-console
  console.error(error.message);
  process.exit(1);
}

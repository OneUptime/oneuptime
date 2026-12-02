# Antigravity plugin manifest schema

`plugin.schema.json` is Google Antigravity's published plugin manifest schema, copied unchanged from [antigravity.google/schemas/v1/plugin.json](https://antigravity.google/schemas/v1/plugin.json) on 2026-12-02, so that `../CodingAgentPlugin.test.ts` can check the coding agent plugin's `.antigravity-plugin/plugin.json` against it without a network.

The schema is closed: Antigravity ignores a key it does not know, `agy plugin validate` reports it, and a known key with the wrong type stops the plugin from loading. [Build plugins](https://antigravity.google/docs/build-plugins) shows a shorter copy of it and asks more of a Marketplace plugin than the schema does: a lowercase kebab-case `name`, and `displayName`, `description`, `version`, `logo`, `suggestedPrompts` and `author` all set. The test checks those too.

Antigravity publishes no schema for `mcp_config.json` beside this one, so the test holds that file to its [MCP guide](https://antigravity.google/docs/mcp#mcp-configuration-structure) instead. Replace `plugin.schema.json` when Antigravity publishes a new version of it.

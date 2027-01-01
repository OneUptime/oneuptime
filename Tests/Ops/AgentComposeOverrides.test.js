"use strict";

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const root = path.resolve(__dirname, "../..");
const agents = path.join(root, "agents");
const dashboard = "packages/App/FeatureSet/Dashboard/src";

// Compose before 5.6 rejects identical security_opt entries across files.
// An existing override can already contain the colon spelling.
describe("agent Compose files coexist with no-new-privileges:true in an override", () => {
  const files = fs
    .readdirSync(agents, { recursive: true })
    .filter((file) => /^docker-compose(\..+)?\.yml$/.test(path.basename(file)));

  test.each(files)("%s", (file) => {
    const { services } = yaml.load(
      fs.readFileSync(path.join(agents, file), "utf8"),
    );
    for (const service of Object.values(services)) {
      if (service.privileged) continue;
      expect(service.security_opt).toContain("no-new-privileges=true");
      expect(service.security_opt).not.toContain("no-new-privileges:true");
    }
  });

  test.each([
    "Install/Probe/install.sh",
    "Install/Runner/install.sh",
    `${dashboard}/Components/ResourceAiAgent/ResourceAiAgentInstall.ts`,
    `${dashboard}/Pages/Database/Utils/DatabaseAgentConfigs.ts`,
    `${dashboard}/Pages/VMware/Utils/DocumentationMarkdown.ts`,
  ])("%s writes the same option", (file) => {
    const source = fs.readFileSync(path.join(root, file), "utf8");
    expect(source).toContain("- no-new-privileges=true");
    expect(source).not.toContain("- no-new-privileges:true");
  });
});

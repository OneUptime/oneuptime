"use strict";

/**
 * The Docker Compose guide's recipe for the quickstart on Unraid (#18702)
 * starts OneUptime: its `volumes:` block, which a person pastes over the one
 * of compose.quickstart.yml, names each volume the file uses, and the file
 * with the probe's security profile gets into the stack's folder. In every
 * language, so a volume the quickstart gains is missed in none.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { REPO_ROOT, readCompose } = require("./Utils/ComposePorts");

const CONTENT = path.join(REPO_ROOT, "packages/App/FeatureSet/Docs/Content");
const LANGUAGES = fs.readdirSync(CONTENT).filter((name) => {
  return fs.existsSync(
    path.join(CONTENT, name, "installation/docker-compose.md"),
  );
});
const QUICKSTART = readCompose("compose.quickstart.yml");
const APPDATA = "/mnt/user/appdata/oneuptime/";
// Where Compose Manager keeps the stack that the recipe has a person name oneuptime.
const STACK = "/boot/config/plugins/compose.manager/projects/oneuptime/";
const PROFILE = "compose.quickstart.seccomp.json";

// The code blocks of the recipe, by their language.
function recipeOf(language) {
  const guide = fs.readFileSync(
    path.join(CONTENT, language, "installation/docker-compose.md"),
    "utf8",
  );
  const recipe = /^:::details [^\n]*Unraid[^\n]*\n([\s\S]*?)^:::$/m.exec(guide);

  expect(recipe).not.toBeNull();

  const blocks = { bash: [], yaml: [], ini: [] };

  for (const [, kind, code] of recipe[1].matchAll(
    /^```(\w+)[^\n]*\n([\s\S]*?)^```$/gm,
  )) {
    blocks[kind].push(code);
  }

  return { text: recipe[1], blocks: blocks };
}

test("the guide is read in all its languages", () => {
  expect(LANGUAGES).toHaveLength(17);
});

describe.each(LANGUAGES)("the recipe for Unraid in %s", (language) => {
  const { text, blocks } = recipeOf(language);

  test("names every volume of the quickstart, and binds the data and the secrets to the folders it makes", () => {
    expect(blocks.yaml).toHaveLength(1);

    const { volumes } = yaml.load(blocks.yaml[0]);

    expect(Object.keys(volumes).sort()).toEqual(
      Object.keys(QUICKSTART.volumes).sort(),
    );

    const bound = Object.keys(volumes).filter((name) => {
      return volumes[name] !== null;
    });

    expect(blocks.bash[0].trim()).toBe(
      `mkdir -p ${APPDATA}{${bound.join(",")}}`,
    );
    expect(bound).toEqual([
      "postgres",
      "clickhouse",
      "server-secrets",
      "agent-secrets",
    ]);

    for (const name of bound) {
      expect(volumes[name]).toEqual({
        driver: "local",
        driver_opts: { type: "none", o: "bind", device: `${APPDATA}${name}` },
      });
    }
  });

  test("puts the probe's security profile where Compose reads it, before the start", () => {
    const read = Object.values(QUICKSTART.services)
      .flatMap((service) => {
        return service.security_opt || [];
      })
      .filter((option) => {
        return option.startsWith("seccomp=");
      });

    expect([...new Set(read)]).toEqual([`seccomp=./${PROFILE}`]);
    expect(blocks.bash[1].trim()).toBe(
      `curl -fsSL https://oneuptime.com/${PROFILE} -o ${STACK}${PROFILE}`,
    );
    expect(text).toContain("`oneuptime`");
    expect(text.indexOf(blocks.bash[1])).toBeLessThan(
      text.indexOf("Compose Up"),
    );
  });
});

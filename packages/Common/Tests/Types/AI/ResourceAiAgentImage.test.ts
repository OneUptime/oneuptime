import {
  RESOURCE_AI_AGENT_IMAGE_TAG_ENV,
  getResourceAiAgentImage,
  getResourceAiAgentImageMoveCommand,
  getResourceAiAgentImageTag,
  getResourceAiAgentImageTagEnvAssignment,
  joinCommandLines,
} from "../../../Types/AI/ResourceAiAgentImage";
import { RESOURCE_AI_AGENT_IMAGE_REPOSITORY } from "../../../Types/ResourceAiAgent/ResourceAiAccess";
import { afterAll, describe, expect, test } from "@jest/globals";
import { SpawnSyncReturns, spawnSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * The image a OneUptime tells people to run its resource AI agent from
 * (#13276): the release it runs, never "the newest", which a self-hosted
 * OneUptime that has not upgraded yet is older than. The newest release
 * only for a build that runs none, by the probe's rules.
 */
describe("the resource AI agent's image", () => {
  test("is the release this OneUptime runs", () => {
    expect(getResourceAiAgentImageTag("18.3.0")).toBe("18.3.0");
    expect(getResourceAiAgentImageTag("v18.3.0")).toBe("18.3.0");
    expect(getResourceAiAgentImage("18.3.0")).toBe(
      "oneuptime/resource-ai-agent:18.3.0",
    );
    expect(RESOURCE_AI_AGENT_IMAGE_REPOSITORY).toBe(
      "oneuptime/resource-ai-agent",
    );
    expect(RESOURCE_AI_AGENT_IMAGE_TAG_ENV).toBe(
      "ONEUPTIME_AI_AGENT_IMAGE_TAG",
    );
    expect(getResourceAiAgentImageTagEnvAssignment("18.3.0")).toBe(
      "ONEUPTIME_AI_AGENT_IMAGE_TAG=18.3.0",
    );
    expect(getResourceAiAgentImageTagEnvAssignment("v18.3.0")).toBe(
      "ONEUPTIME_AI_AGENT_IMAGE_TAG=18.3.0",
    );
  });

  test.each([undefined, null, "", "1.0.0", "18.4.0-rc.1", "not a version"])(
    "is the newest release for a build that runs none (%p)",
    (serverVersion: unknown) => {
      expect(getResourceAiAgentImageTag(serverVersion)).toBe("release");
      expect(getResourceAiAgentImage(serverVersion)).toBe(
        "oneuptime/resource-ai-agent:release",
      );
      expect(getResourceAiAgentImageTagEnvAssignment(serverVersion)).toBeNull();
    },
  );
});

/*
 * Compose pulls the tag its docker-compose.yml names and ECS the one its
 * task definition names, so an upgrade first moves the agent's image in
 * that file. Run with the real sed, on the files people have.
 */
describe("the command that moves the agent's image in a file", () => {
  const work: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "resource-ai-agent-image-"),
  );

  afterAll(() => {
    fs.rmSync(work, { recursive: true, force: true });
  });

  function runIn(directory: string, command: string): void {
    const shell: SpawnSyncReturns<string> = spawnSync("sh", ["-c", command], {
      cwd: directory,
      encoding: "utf8",
    });
    expect({ status: shell.status, stderr: shell.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
  }

  test("moves the agent, and only the agent, to the release this OneUptime runs", () => {
    const directory: string = fs.mkdtempSync(path.join(work, "compose-"));
    const file: string = path.join(directory, "docker-compose.yml");
    const before: string = [
      "services:",
      "  oneuptime-docker-agent:",
      "    image: oneuptime/docker-agent:release",
      "  oneuptime-docker-ai-agent:",
      "    image: oneuptime/resource-ai-agent:release",
      "",
    ].join("\n");
    fs.writeFileSync(file, before);

    runIn(directory, getResourceAiAgentImageMoveCommand("18.3.0")!);

    expect(fs.readFileSync(file, "utf8")).toBe(
      before.replace(
        "oneuptime/resource-ai-agent:release",
        "oneuptime/resource-ai-agent:18.3.0",
      ),
    );
    // The file as it was stays beside it.
    expect(fs.readFileSync(`${file}.bak`, "utf8")).toBe(before);
  });

  test("replaces whatever tag the file names, and keeps a mirror's registry", () => {
    const directory: string = fs.mkdtempSync(path.join(work, "mirror-"));
    const file: string = path.join(directory, "docker-compose.yml");
    fs.writeFileSync(
      file,
      "    image: registry.example.com/oneuptime/resource-ai-agent:17.9.1\n",
    );

    runIn(directory, getResourceAiAgentImageMoveCommand("v18.3.0")!);

    expect(fs.readFileSync(file, "utf8")).toBe(
      "    image: registry.example.com/oneuptime/resource-ai-agent:18.3.0\n",
    );
  });

  test("moves the image in a file it is told, such as an ECS task definition", () => {
    const directory: string = fs.mkdtempSync(path.join(work, "ecs-"));
    const file: string = path.join(directory, "task-definition.json");
    fs.writeFileSync(
      file,
      JSON.stringify({
        family: "oneuptime-ai-agent",
        containerDefinitions: [
          {
            name: "oneuptime-ai-agent",
            image: "docker.io/oneuptime/resource-ai-agent:release",
          },
        ],
      }),
    );

    runIn(
      directory,
      getResourceAiAgentImageMoveCommand("18.3.0", "task-definition.json")!,
    );

    expect(
      JSON.parse(fs.readFileSync(file, "utf8")).containerDefinitions[0].image,
    ).toBe("docker.io/oneuptime/resource-ai-agent:18.3.0");
  });

  test("replaces a compose parameter expansion tag (${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release})", () => {
    const directory: string = fs.mkdtempSync(path.join(work, "expansion-"));
    const file: string = path.join(directory, "docker-compose.yml");
    const before: string = [
      "services:",
      "  oneuptime-proxmox-agent:",
      "    image: otel/opentelemetry-collector-contrib:0.166.0",
      "  oneuptime-proxmox-ai-agent:",
      "    image: oneuptime/resource-ai-agent:${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release}",
      "",
    ].join("\n");
    fs.writeFileSync(file, before);

    runIn(directory, getResourceAiAgentImageMoveCommand("18.3.0")!);

    expect(fs.readFileSync(file, "utf8")).toBe(
      before.replace(
        "oneuptime/resource-ai-agent:${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release}",
        "oneuptime/resource-ai-agent:18.3.0",
      ),
    );
  });

  test("names docker-compose.yml unless told another file", () => {
    expect(getResourceAiAgentImageMoveCommand("18.3.0")).toBe(
      "sed -i.bak 's#oneuptime/resource-ai-agent:[A-Za-z0-9._:${}-]*#oneuptime/resource-ai-agent:18.3.0#' docker-compose.yml",
    );
  });

  test.each([undefined, "", "1.0.0", "18.4.0-rc.1"])(
    "is none for a build that runs no release (%p): the file's own tag is pulled",
    (serverVersion: unknown) => {
      expect(getResourceAiAgentImageMoveCommand(serverVersion)).toBeNull();
    },
  );

  test("command lines leave out the ones that are not there", () => {
    expect(
      joinCommandLines([
        "cd /opt/agent",
        getResourceAiAgentImageMoveCommand(undefined),
        "docker compose pull",
      ]),
    ).toBe("cd /opt/agent\ndocker compose pull");
  });
});

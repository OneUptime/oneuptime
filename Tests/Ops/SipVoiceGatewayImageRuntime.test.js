"use strict";

/**
 * The SIP Voice Gateway image, started as it ships, doing what it is for.
 *
 * The gateway is a Rust binary now (rust/bins/oneuptime-sip-voice-gateway,
 * rust/Dockerfile.sip-voice-gateway): the image must carry no Node.js, and
 * still carry what the gateway speaks with, eSpeak-NG from Debian and the
 * pinned Piper. So this starts the built image with its own command, as the
 * chart and Docker Compose start it, beside a stand-in for a SIP PBX on this
 * machine, and checks:
 *
 *   - it runs as uid 1000, the user the chart runs it as, with no capability,
 *     as there, and with no node, nodejs, npm or npx anywhere in it, eSpeak-NG
 *     answering, and Piper with every library it links;
 *   - its own health check passes, and /healthz and /voices say eSpeak-NG
 *     speaks (no Piper voice is mounted);
 *   - a signed call to the stand-in is answered, spoken over G.711 RTP for
 *     longer than the gateway's tone could last (so eSpeak-NG spoke it), and
 *     hung up with BYE; a call signed with another secret is refused;
 *   - it stops on SIGTERM with exit code 0.
 *
 * Needs Docker and the image. The Build workflow builds the image on every
 * pull request and runs this suite against it with
 * RUN_SIP_VOICE_GATEWAY_IMAGE_RUNTIME_TESTS=1 and SIP_VOICE_GATEWAY_IMAGE set
 * to the tag it built; without them the suite is skipped. Locally:
 *
 *   RUN_SIP_VOICE_GATEWAY_IMAGE_RUNTIME_TESTS=1 SIP_VOICE_GATEWAY_IMAGE=<tag> npx jest SipVoiceGatewayImageRuntime
 *
 * The container runs on the host's network (so it reaches the stand-in on
 * 127.0.0.1) with a free port of its own, and a name of its own, and is
 * removed afterwards. OPS_RUNTIME_NAME_PREFIX (default oneuptime) starts its
 * name, for a machine where others run Docker too.
 */

const crypto = require("crypto");
const dgram = require("dgram");
const fs = require("fs");
const net = require("net");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RUN = process.env.RUN_SIP_VOICE_GATEWAY_IMAGE_RUNTIME_TESTS === "1";
const NAME_PREFIX = process.env.OPS_RUNTIME_NAME_PREFIX || "oneuptime";
// The tag the Build workflow builds the image under, and runs this suite with.
const CI_IMAGE = "oneuptime-sip-voice-gateway:ci";
const IMAGE = process.env.SIP_VOICE_GATEWAY_IMAGE || CI_IMAGE;
const DOCKERFILE = "./rust/Dockerfile.sip-voice-gateway";
const describeRuntime = RUN ? describe : describe.skip;

const WAIT_FOR_GATEWAY_MS = 2 * 60 * 1000;

jest.setTimeout(WAIT_FOR_GATEWAY_MS + 2 * 60 * 1000);

describe("the Build workflow runs these checks", () => {
  test("its SIP Voice Gateway job builds the image from the Rust Dockerfile under the tag this suite reads, then runs the suite with RUN_SIP_VOICE_GATEWAY_IMAGE_RUNTIME_TESTS=1", () => {
    const job = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "build.yml"),
        "utf8",
      ),
    ).jobs["docker-build-sip-voice-gateway"];
    const commands = job.steps.map((step) => {
      return [step.run, step.with && step.with.command]
        .filter(Boolean)
        .join("\n");
    });
    const build = commands.findIndex((command) => {
      return (
        command.includes("docker build") &&
        command.includes(`-t ${CI_IMAGE} `) &&
        command.includes(DOCKERFILE)
      );
    });
    const runtime = commands.findIndex((command) => {
      return (
        command.includes("RUN_SIP_VOICE_GATEWAY_IMAGE_RUNTIME_TESTS=1") &&
        command.includes(`SIP_VOICE_GATEWAY_IMAGE=${CI_IMAGE} `) &&
        command.includes("SipVoiceGatewayImageRuntime")
      );
    });

    expect(build).toBeGreaterThanOrEqual(0);
    expect(runtime).toBeGreaterThan(build);
  });

  test("the Dockerfile builds the gateway's binary, runs it as 1000:1000, and has its own health check", () => {
    const dockerfile = fs.readFileSync(
      path.join(REPO_ROOT, DOCKERFILE),
      "utf8",
    );

    expect(dockerfile).toContain(
      "cargo build --release --locked --bin oneuptime-sip-voice-gateway",
    );
    expect(dockerfile).toMatch(/^USER 1000:1000$/m);
    expect(dockerfile).toContain(
      'CMD ["/usr/local/bin/oneuptime-sip-voice-gateway", "healthcheck"]',
    );
    expect(dockerfile).toContain(
      'ENTRYPOINT ["/usr/local/bin/oneuptime-sip-voice-gateway"]',
    );
    // Nothing of Node is built or copied (comments may name it).
    const instructions = dockerfile
      .split("\n")
      .filter((line) => {
        return !line.trim().startsWith("#");
      })
      .join("\n");
    expect(instructions).not.toMatch(/\bnode\b|\bnpm\b|node_modules/);
  });
});

function docker(args, options = {}) {
  return spawnSync("docker", args, { encoding: "utf8", ...options });
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => {
        resolve(port);
      });
    });
  });
}

function sleep(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

function bind(socket) {
  return new Promise((resolve) => {
    socket.bind(0, "127.0.0.1", resolve);
  });
}

function sign(body, secret) {
  return `sha256=${crypto.createHmac("sha256", secret).update(body, "utf8").digest("hex")}`;
}

// A SIP message's start line, first value of each header, and body.
function parseSip(text) {
  const separator = text.indexOf("\r\n\r\n");
  const head = separator === -1 ? text : text.slice(0, separator);
  const body = separator === -1 ? "" : text.slice(separator + 4);
  const lines = head.split("\r\n");
  const headers = {};
  for (const line of lines.slice(1)) {
    const colon = line.indexOf(":");
    if (colon <= 0) {
      continue;
    }
    const name = line.slice(0, colon).trim().toLowerCase();
    if (!(name in headers)) {
      headers[name] = line.slice(colon + 1).trim();
    }
  }
  const start = lines[0] || "";
  const request = /^([A-Z]+) \S+ SIP\/2\.0$/.exec(start);
  return {
    start,
    method: request ? request[1] : null,
    headers,
    body,
  };
}

// A response to `request`, its Via, From, Call-ID and CSeq copied.
function sipResponse(request, code, reason, extra = [], body = "") {
  const to = request.headers.to || "";
  const lines = [
    `SIP/2.0 ${code} ${reason}`,
    `Via: ${request.headers.via || ""}`,
    `From: ${request.headers.from || ""}`,
    `To: ${to.includes(";tag=") ? to : `${to};tag=standin`}`,
    `Call-ID: ${request.headers["call-id"] || ""}`,
    `CSeq: ${request.headers.cseq || ""}`,
    ...extra,
    `Content-Length: ${Buffer.byteLength(body, "utf8")}`,
  ];
  return Buffer.from(`${lines.join("\r\n")}\r\n\r\n${body}`, "utf8");
}

/*
 * A SIP PBX on 127.0.0.1: it answers an INVITE at once with an SDP answer
 * pointing at an RTP socket of its own (PCMU and telephone-event), and a BYE
 * with 200 OK. It records the requests and the RTP it hears.
 */
async function standInPbx() {
  const sip = dgram.createSocket("udp4");
  const rtp = dgram.createSocket("udp4");
  const methods = [];
  const rtpPackets = [];
  await bind(sip);
  await bind(rtp);
  const rtpPort = rtp.address().port;

  rtp.on("message", (packet) => {
    rtpPackets.push(packet);
  });
  sip.on("message", (buffer, peer) => {
    const message = parseSip(buffer.toString("utf8"));
    if (!message.method) {
      return;
    }
    methods.push(message.method);
    let answer = null;
    if (message.method === "INVITE") {
      const sdp = [
        "v=0",
        "o=standin 1 1 IN IP4 127.0.0.1",
        "s=StandIn",
        "c=IN IP4 127.0.0.1",
        "t=0 0",
        `m=audio ${rtpPort} RTP/AVP 0 101`,
        "a=rtpmap:0 PCMU/8000",
        "a=rtpmap:101 telephone-event/8000",
        "",
      ].join("\r\n");
      answer = sipResponse(
        message,
        200,
        "OK",
        ["Content-Type: application/sdp"],
        sdp,
      );
    } else if (message.method === "BYE") {
      answer = sipResponse(message, 200, "OK");
    }
    if (answer) {
      sip.send(answer, peer.port, peer.address);
    }
  });

  return {
    port: sip.address().port,
    methods,
    rtpPackets,
    close: () => {
      sip.close();
      rtp.close();
    },
  };
}

describeRuntime("the SIP Voice Gateway image", () => {
  const containerName = `${NAME_PREFIX}-sip-voice-gateway-runtime-${crypto.randomBytes(4).toString("hex")}`;
  const secret = crypto.randomBytes(16).toString("hex");

  let pbx;
  let port;
  let healthy = false;

  beforeAll(async () => {
    expect(docker(["image", "inspect", IMAGE]).status).toBe(0);
    pbx = await standInPbx();
    port = await freePort();

    const started = docker([
      "run",
      "-d",
      "--name",
      containerName,
      "--network",
      "host",
      // As the Helm chart runs it (#17125).
      "--cap-drop",
      "ALL",
      "--security-opt",
      "no-new-privileges:true",
      "-e",
      `PORT=${port}`,
      "-e",
      "BIND_HOST=127.0.0.1",
      "-e",
      `GATEWAY_SECRET=${secret}`,
      // The stand-in is on this machine, which the gateway calls only where
      // its settings name it as the telephone system's.
      "-e",
      "SIP_PBX_HOST=127.0.0.1",
      IMAGE,
    ]);
    expect(started.stderr).toBe("");
    expect(started.status).toBe(0);

    const deadline = Date.now() + WAIT_FOR_GATEWAY_MS;
    while (Date.now() < deadline && !healthy) {
      try {
        const response = await fetch(`http://127.0.0.1:${port}/healthz`);
        healthy = response.status === 200;
      } catch {
        // Not listening yet.
      }
      if (!healthy) {
        const state = docker([
          "inspect",
          "--format",
          "{{.State.Running}}",
          containerName,
        ]);
        if (state.stdout.trim() !== "true") {
          break;
        }
        await sleep(500);
      }
    }
  });

  afterAll(() => {
    docker(["rm", "-f", "-v", containerName]);
    if (pbx) {
      pbx.close();
    }
  });

  test("it runs as uid 1000 with no Node.js, and with eSpeak-NG and Piper", () => {
    const logs = docker(["logs", containerName]);
    expect({ healthy, logs: healthy ? "" : logs.stdout + logs.stderr }).toEqual(
      { healthy: true, logs: "" },
    );

    expect(
      docker([
        "image",
        "inspect",
        "--format",
        "{{.Config.User}}",
        IMAGE,
      ]).stdout.trim(),
    ).toBe("1000:1000");
    expect(docker(["exec", containerName, "id", "-u"]).stdout.trim()).toBe(
      "1000",
    );

    const node = docker([
      "exec",
      containerName,
      "sh",
      "-c",
      "command -v node nodejs npm npx corepack || true; find / -xdev \\( -name node -o -name nodejs -o -name npm \\) \\( -type f -o -type l \\) 2>/dev/null || true",
    ]);
    expect(node.stdout.trim()).toBe("");

    const espeak = docker(["exec", containerName, "espeak-ng", "--version"]);
    expect(espeak.status).toBe(0);
    expect(espeak.stdout).toMatch(/eSpeak NG/);

    const piper = docker([
      "exec",
      containerName,
      "sh",
      "-c",
      "test -x /usr/local/bin/piper && ldd /usr/local/lib/piper/piper",
    ]);
    expect(piper.status).toBe(0);
    expect(piper.stdout).not.toMatch(/not found/);
  });

  test("its health check passes, and /healthz and /voices say eSpeak-NG speaks", async () => {
    const check = docker([
      "exec",
      containerName,
      "/usr/local/bin/oneuptime-sip-voice-gateway",
      "healthcheck",
    ]);
    expect({ status: check.status, stderr: check.stderr }).toEqual({
      status: 0,
      stderr: "",
    });

    const health = await (
      await fetch(`http://127.0.0.1:${port}/healthz`)
    ).json();
    expect(health).toMatchObject({
      ok: true,
      service: "oneuptime-sip-voice-gateway",
      ttsEngine: "espeak-ng",
      piperBinaryAvailable: true,
      inboundSipEnabled: false,
      srtpMode: "off",
      sipRegistration: { state: "disabled" },
    });

    const voices = await (
      await fetch(`http://127.0.0.1:${port}/voices`)
    ).json();
    expect(voices).toMatchObject({
      ok: true,
      activeEngine: "espeak-ng",
      piperBinaryAvailable: true,
      piperVoices: [],
      espeakAvailable: true,
    });
  });

  test("a signed call is answered, spoken by eSpeak-NG over G.711 RTP and hung up; another secret is refused", async () => {
    const body = JSON.stringify({
      callId: "image-runtime-call",
      to: "+15551112222",
      message: "The production database is down. Press 1 to acknowledge.",
      sync: true,
      dtmfTimeoutMs: 200,
      sip: { pbxHost: "127.0.0.1", pbxPort: pbx.port, transport: "udp" },
    });
    const response = await fetch(`http://127.0.0.1:${port}/call`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-OneUptime-Signature": sign(body, secret),
      },
      body,
    });
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({
      ok: true,
      callId: "image-runtime-call",
      outcome: "answered",
      sipStatusCode: 200,
    });
    await sleep(500);

    expect(pbx.methods).toEqual(
      expect.arrayContaining(["INVITE", "ACK", "BYE"]),
    );
    // The gateway's tone lasts 1.2 s at most, 60 frames of 20 ms: more is speech.
    expect(pbx.rtpPackets.length).toBeGreaterThan(60);
    expect(pbx.rtpPackets[0].length).toBe(172);
    expect(pbx.rtpPackets[0][1] & 0x7f).toBe(0);

    const forged = await fetch(`http://127.0.0.1:${port}/call`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-OneUptime-Signature": sign(body, "another-secret"),
      },
      body,
    });
    expect(forged.status).toBe(403);
  });

  test("it stops on SIGTERM with exit code 0, having said where it listened", () => {
    expect(docker(["stop", "--time", "30", containerName]).status).toBe(0);
    expect(
      docker([
        "inspect",
        "--format",
        "{{.State.ExitCode}}",
        containerName,
      ]).stdout.trim(),
    ).toBe("0");
    const logs = docker(["logs", containerName]);
    expect(logs.stdout).toContain(
      `OneUptime SIP Voice Gateway listening on port ${port}`,
    );
    expect(`${logs.stdout}\n${logs.stderr}`).not.toMatch(/panicked at/);
  });
});

"use strict";

/**
 * The reverse proxies the Docker Compose guide shows, each run as it stands on
 * the page, in front of the real ingress (#13264).
 *
 * Whoever has a proxy of their own copies a recipe from "Use your own reverse
 * proxy" or "Custom domains behind your own proxy". One that shows the sign-in
 * page and breaks something else is found out late and far from its cause: live
 * updates, an upload, the address a visitor is counted by, the page of a
 * virtual machine, an exporter that is told its telemetry was not taken. So
 * each recipe has to carry all of it here, over IPv4 and over IPv6.
 *
 * Nothing of a recipe is written down here a second time: the proxy's files,
 * its commands, the lines of config.env and Traefik's labels are the page's,
 * and the ingress runs with the environment, the labels and the ports that
 * Docker Compose makes of them. On a Docker network of its own run
 *
 *   server    the network of the server, where the ingress's ports are
 *             published; the proxy under test is in it too;
 *   ingress   the ingress (Utils/IngressInDocker.js);
 *   app       a stand-in App, which says how each request arrived;
 *   internet  the visitor, and Let's Encrypt's address, in front of
 *   pebble    Let's Encrypt's own server for tests, of which Caddy and
 *             Traefik order their certificates.
 *
 * A recipe runs in the official image of the proxy's newest release, and in
 * the packages of Ubuntu 22.04, the oldest that people still run.
 *
 * Cloudflare Tunnel and an AWS load balancer need an account, so theirs are
 * not run.
 *
 * Needs Docker with its Compose plugin, and openssl. Proxy Recipes Test runs it
 * with RUN_PROXY_RECIPE_TESTS=1; without it that part is skipped. It removes
 * the containers and the network it creates, and nothing else.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");

const { REPO_ROOT, renderCompose } = require("./Utils/ComposePorts");
const { codeOf, sectionOf, settingsOf, tabsOf } = require("./Utils/GuideCode");
const {
  NODE_IMAGE,
  docker,
  makeCertificate,
  nginxImage,
  pull,
  runIngress,
} = require("./Utils/IngressInDocker");

const RUN = process.env.RUN_PROXY_RECIPE_TESTS === "1";
const describeRuntime = RUN ? describe : describe.skip;

const FIXTURES = path.join(__dirname, "Fixtures", "ProxyRecipes");
const WORKFLOW = ".github/workflows/test.proxy-recipes.yaml";
const PAGE =
  "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md";
const GUIDE = fs.readFileSync(path.join(REPO_ROOT, PAGE), "utf8");

// The names the page's own examples have, and a domain of somebody's.
const HOST = "oneuptime.example.com";
const CUSTOM_DOMAIN = "status.customer.example";
const UNVERIFIED_DOMAIN = "unknown.customer.example";
const LETS_ENCRYPT = "acme-v02.api.letsencrypt.org";

const TABS = tabsOf(sectionOf(GUIDE, "#### Configure the proxy"));
const NEED_AN_ACCOUNT = ["Cloudflare Tunnel", "AWS ALB"];
const CADDY_DOMAINS = codeOf(
  sectionOf(GUIDE, "#### Let Caddy order the certificates"),
);
const HAPROXY_DOMAINS = codeOf(
  sectionOf(GUIDE, "#### Pass the domains on to OneUptime with HAProxy"),
);

// The distributions whose packages a recipe runs in: the oldest and the newest.
const OLDEST = "ubuntu:22.04";
const NEWEST = "debian:stable-slim";

/** What `blocks` have people write into config.env. */
function settingsIn(blocks) {
  return Object.assign(
    {},
    ...blocks
      .filter((block) => {
        return block.title === "config.env";
      })
      .map((block) => {
        return settingsOf(block.text);
      }),
  );
}

const SETTINGS = settingsIn(
  codeOf(sectionOf(GUIDE, "### Use your own reverse proxy")),
);

/** The text of each file `blocks` show, by its name. */
function filesIn(blocks) {
  return Object.fromEntries(
    blocks.map((block) => {
      return [block.title, block.text];
    }),
  );
}

// A shell command that ends with the proxy in the foreground.
const shell = (...commands) => {
  return ["sh", "-c", commands.join(" && ")];
};

/*
 * How each proxy is started with the files of its recipe: what is mounted into
 * its container, and the command it runs, for the image's own where none is
 * given.
 */
const STARTS = {
  Caddy: (blocks) => {
    return {
      files: { "/etc/caddy/Caddyfile": filesIn(blocks).Caddyfile },
    };
  },
  Nginx: (blocks) => {
    return {
      files: filesIn(blocks),
      command: shell("nginx -t", "exec nginx -g 'daemon off;'"),
    };
  },
  Traefik: (blocks) => {
    // The labels' part of the tab begins with the static configuration again.
    return { files: filesIn(blocks.slice(0, 2)) };
  },
  "Traefik with labels": () => {
    const [configuration, , provider] = TABS.get("Traefik");

    return {
      files: {
        [configuration.title]: yaml.dump({
          ...yaml.load(configuration.text),
          ...yaml.load(provider.text),
        }),
      },
      options: ["-v", "/var/run/docker.sock:/var/run/docker.sock:ro"],
    };
  },
  // "Keep the global section, and put these sections after it, in place of the rest".
  HAProxy: (blocks) => {
    return {
      files: { "/recipe.cfg": filesIn(blocks)["/etc/haproxy/haproxy.cfg"] },
      command: shell(
        "mkdir -p /etc/haproxy /run/haproxy",
        "touch /etc/haproxy/haproxy.cfg",
        "sed '/^defaults/,$d' /etc/haproxy/haproxy.cfg > /tmp/global.cfg",
        "cat /tmp/global.cfg /recipe.cfg > /etc/haproxy/haproxy.cfg",
        "haproxy -c -f /etc/haproxy/haproxy.cfg",
        "exec haproxy -db -f /etc/haproxy/haproxy.cfg",
      ),
    };
  },
  Apache: ([modules, site]) => {
    return {
      files: { [site.title]: site.text },
      command: shell(
        modules.text.trim(),
        "sudo a2ensite oneuptime",
        "sudo apachectl configtest",
        "exec apachectl -D FOREGROUND",
      ),
    };
  },
};

const EVERYTHING = [
  "http",
  "page",
  "upload",
  "liveUpdates",
  "stream",
  "telemetry",
];

/*
 * Every recipe with what it runs in. `opens` is what a visitor does under each
 * name; `settings` go into config.env after those of the steps above.
 */
const RECIPES = [
  { proxy: "Caddy", images: ["caddy:2"] },
  { proxy: "Nginx", images: ["nginx:stable", OLDEST] },
  { proxy: "Traefik", images: ["traefik:v3"] },
  { proxy: "Traefik with labels", images: ["traefik:v3"] },
  { proxy: "HAProxy", images: ["haproxy:lts", OLDEST] },
  { proxy: "Apache", images: [NEWEST, OLDEST] },
  {
    proxy: "Caddy",
    blocks: CADDY_DOMAINS,
    images: ["caddy:2"],
    opens: {
      [HOST]: EVERYTHING,
      [CUSTOM_DOMAIN]: ["http", "statusPage"],
    },
  },
  {
    proxy: "HAProxy",
    blocks: HAPROXY_DOMAINS,
    images: ["haproxy:lts", OLDEST],
    settings: settingsIn(HAPROXY_DOMAINS),
    opens: {
      [HOST]: EVERYTHING,
      // Plain HTTP reaches OneUptime, which answers Let's Encrypt's checks.
      [CUSTOM_DOMAIN]: ["challenge", "statusPage"],
    },
  },
].flatMap(({ images, ...recipe }) => {
  return images.map((image) => {
    return {
      blocks: TABS.get(recipe.proxy),
      settings: {},
      opens: { [HOST]: EVERYTHING },
      ...recipe,
      image,
      title: `${recipe.proxy}${recipe.blocks ? ", with custom domains," : ""} in ${image}`,
    };
  });
});

jest.setTimeout(10 * 60 * 1000);

describe("the recipes the guide shows", () => {
  test("each is run, but for those that need an account", () => {
    const run = RECIPES.map((recipe) => {
      return recipe.proxy;
    });

    expect(
      [...TABS.keys()].filter((name) => {
        return !run.includes(name);
      }),
    ).toEqual(NEED_AN_ACCOUNT);
  });

  test("Proxy Recipes Test runs them, on what they are made of and every night", () => {
    const workflow = yaml.load(
      fs.readFileSync(path.join(REPO_ROOT, WORKFLOW), "utf8"),
    );
    const steps = Object.values(workflow.jobs).flatMap((job) => {
      return job.steps;
    });

    expect(
      steps.filter((step) => {
        return (
          step.env &&
          step.env.RUN_PROXY_RECIPE_TESTS === "1" &&
          step.run.includes("ProxyRecipes")
        );
      }),
    ).toHaveLength(1);
    expect(workflow.on.schedule).toHaveLength(1);
    expect(workflow.on.pull_request.paths).toEqual(
      expect.arrayContaining([PAGE, "packages/Nginx/**", WORKFLOW]),
    );
  });
});

describeRuntime("OneUptime behind a proxy set up as the guide shows", () => {
  const suffix = `${process.pid}-${crypto.randomBytes(3).toString("hex")}`;
  const nameOf = (role) => {
    return `oneuptime-ops-proxy-recipes-${role}-${suffix}`;
  };
  const network = nameOf("network");
  const packages = (distribution) => {
    return `oneuptime-ops-proxy-recipes:${distribution.replace(/\W/g, "-")}`;
  };
  let directory;

  // docker, or an error that says what it said.
  function must(args) {
    const result = docker(args);

    if (result.status !== 0) {
      throw new Error(`docker ${args.join(" ")}: ${result.output}`);
    }

    return result.stdout;
  }

  // A container of the network under the names `aliases`, from Node's image.
  function startNode(role, aliases, options, command) {
    must([
      "run",
      "-d",
      "--name",
      nameOf(role),
      "--network",
      network,
      ...aliases.flatMap((alias) => {
        return ["--network-alias", alias];
      }),
      "--memory",
      "256m",
      "-v",
      `${FIXTURES}:/fixtures:ro`,
      "-v",
      `${directory}/certificates:/certificates:ro`,
      ...options,
      NODE_IMAGE,
      "node",
      ...command,
    ]);
  }

  // The addresses of a container: by "4" and "6".
  function addressesOf(role) {
    const [address] = Object.values(
      JSON.parse(must(["inspect", nameOf(role)]))[0].NetworkSettings.Networks,
    );

    return { 4: address.IPAddress, 6: address.GlobalIPv6Address };
  }

  /*
   * The ingress as Docker Compose starts it with `settings` in config.env and
   * the page's labels in docker-compose.override.yml, behind the ports it
   * publishes on the server.
   */
  function startOneUptime(settings) {
    const override = path.join(directory, "docker-compose.override.yml");
    const { app, ingress } = renderCompose(
      ["docker-compose.yml", path.relative(REPO_ROOT, override)],
      settings,
    ).services;
    const environment = {
      ...ingress.environment,
      // What run.sh adds: Docker's own resolver, and telemetry sent to the App.
      NGINX_RESOLVER: "127.0.0.11",
      SERVER_INGEST_HOSTNAME: ingress.environment.SERVER_APP_HOSTNAME,
      INGEST_PORT: ingress.environment.APP_PORT,
    };

    docker(["rm", "-f", nameOf("ingress")]);

    const started = runIngress([
      "--name",
      nameOf("ingress"),
      "--network",
      network,
      "--network-alias",
      "ingress",
      "--memory",
      "512m",
      ...Object.entries(environment).flatMap(([key, value]) => {
        return ["-e", `${key}=${value}`];
      }),
      ...Object.entries(ingress.labels).flatMap(([key, value]) => {
        return ["-l", `${key}=${value}`];
      }),
      "-v",
      `${directory}/certificates:/etc/nginx/certs/StatusPageCerts:ro`,
    ]);

    if (started.status !== 0) {
      throw new Error(`the ingress did not start: ${started.output}`);
    }

    return {
      hops: app.environment.TRUSTED_PROXY_HOPS,
      ports: ingress.ports,
      appPort: ingress.environment.APP_PORT,
    };
  }

  // What becomes of what a visitor does under `name`.
  function visit(name, family, hops, what) {
    const result = docker([
      "exec",
      nameOf("internet"),
      "node",
      "/fixtures/visitor.js",
      name,
      family,
      hops,
      ...what,
    ]);

    return result.status === 0 ? JSON.parse(result.stdout) : result.output;
  }

  // What should become of it: everything arrives as the visitor sent it.
  function asSent(name, visitor, what) {
    const arrives = { host: name, received: 0, visitor };
    const all = {
      http: `https://${name}/?x=1`,
      challenge: {
        ...arrives,
        // Where the ingress sends it.
        url: "/api/status-page/.well-known/acme-challenge/token",
        scheme: "http",
      },
      page: {
        ...arrives,
        url: "/dashboard/proxmox/node/qemu%2F100?x=1",
        scheme: "https",
      },
      statusPage: { ...arrives, url: "/?x=1", scheme: "https" },
      upload: true,
      liveUpdates: "ping",
      stream: true,
      telemetry: { withKey: "0", withoutKey: "16" },
    };

    return Object.fromEntries(
      what.map((visits) => {
        return [visits, all[visits]];
      }),
    );
  }

  beforeAll(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-proxies-"));
    fs.mkdirSync(path.join(directory, "certificates"));
    fs.chmodSync(directory, 0o755);

    for (const name of [HOST, CUSTOM_DOMAIN, LETS_ENCRYPT]) {
      makeCertificate(path.join(directory, "certificates"), name);
    }

    fs.writeFileSync(
      path.join(directory, "docker-compose.override.yml"),
      filesIn(TABS.get("Traefik"))["docker-compose.override.yml"],
    );

    const official = RECIPES.map((recipe) => {
      return recipe.image;
    }).filter((image) => {
      return image !== OLDEST && image !== NEWEST;
    });

    for (const image of new Set([
      NODE_IMAGE,
      nginxImage(),
      "ghcr.io/letsencrypt/pebble:latest",
      ...official,
    ])) {
      pull(image);
    }

    for (const distribution of [OLDEST, NEWEST]) {
      must([
        "build",
        "--quiet",
        "--build-arg",
        `DISTRIBUTION=${distribution}`,
        "-t",
        packages(distribution),
        "-f",
        path.join(FIXTURES, "packages.Dockerfile"),
        FIXTURES,
      ]);
    }

    const prefix = crypto.randomBytes(5).toString("hex");

    must([
      "network",
      "create",
      "--ipv6",
      "--subnet",
      `fd${prefix.slice(0, 2)}:${prefix.slice(2, 6)}:${prefix.slice(6)}::/64`,
      network,
    ]);

    const { appPort, ports } = startOneUptime(SETTINGS);

    startNode("app", ["app"], [], ["/fixtures/app.js", appPort, CUSTOM_DOMAIN]);
    startNode(
      "server",
      [HOST, CUSTOM_DOMAIN, UNVERIFIED_DOMAIN],
      [],
      [
        "/fixtures/published-ports.js",
        ...ports.map((port) => {
          // One without a number of its own gets a free one from Docker.
          return `${port.host_ip}:${port.published ?? 0}=ingress:${port.target}`;
        }),
      ],
    );
    startNode("internet", [LETS_ENCRYPT], [], ["/fixtures/lets-encrypt.js"]);
    must([
      "run",
      "-d",
      "--name",
      nameOf("pebble"),
      "--network",
      network,
      "--network-alias",
      "pebble",
      "--memory",
      "256m",
      "-e",
      "PEBBLE_VA_NOSLEEP=1",
      "-v",
      `${FIXTURES}/pebble.json:/pebble.json:ro`,
      "-v",
      `${directory}/certificates:/certificates:ro`,
      "ghcr.io/letsencrypt/pebble:latest",
      "-config",
      "/pebble.json",
    ]);

    /*
     * Until it answers at Let's Encrypt's address: a Caddy that asks before
     * gives up in half a second, and asks the real staging server a minute on.
     */
    const asked = docker([
      "exec",
      "-e",
      "NODE_TLS_REJECT_UNAUTHORIZED=0",
      nameOf("internet"),
      "node",
      "-e",
      `(async () => {
        const deadline = Date.now() + 60 * 1000;
        for (;;) {
          const answer = await fetch("https://${LETS_ENCRYPT}/directory").catch((error) => error);
          if (answer.ok) return;
          if (Date.now() > deadline) throw answer;
          await new Promise((resolve) => setTimeout(resolve, 200));
        }
      })()`,
    ]);

    if (asked.status !== 0) {
      throw new Error(
        `Let's Encrypt's stand-in does not answer: ${asked.output}\n${docker(["logs", nameOf("internet")]).output}\n${docker(["logs", nameOf("pebble")]).output}`,
      );
    }
  });

  afterAll(() => {
    docker([
      "rm",
      "-f",
      "--volumes",
      ...["proxy", "internet", "pebble", "ingress", "app", "server"].map(
        nameOf,
      ),
    ]);
    docker(["network", "rm", network]);

    if (directory) {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  describe.each(RECIPES)("$title", ({ proxy, blocks, image, ...recipe }) => {
    let hops;

    beforeAll(async () => {
      ({ hops } = startOneUptime({
        ...SETTINGS,
        ...recipe.settings,
        // "Put it in config.env, in place of 172.18.0.1".
        ...(recipe.settings.INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES
          ? {
              INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES:
                addressesOf("server")[4],
            }
          : {}),
      }));

      const { files, command = [], options = [] } = STARTS[proxy](blocks);
      const certificate = path.join(directory, "certificates", HOST);
      const mounts = {
        // Where Certbot puts a certificate, and HAProxy's own file of both.
        [`/etc/letsencrypt/live/${HOST}/fullchain.pem`]: fs.readFileSync(
          `${certificate}.crt`,
          "utf8",
        ),
        [`/etc/letsencrypt/live/${HOST}/privkey.pem`]: fs.readFileSync(
          `${certificate}.key`,
          "utf8",
        ),
        [`/etc/haproxy/certs/${HOST}.pem`]: ["crt", "key"]
          .map((half) => {
            return fs.readFileSync(`${certificate}.${half}`, "utf8");
          })
          .join(""),
        ...files,
      };
      const recipeDirectory = fs.mkdtempSync(path.join(directory, "recipe-"));

      fs.chmodSync(recipeDirectory, 0o755);
      docker(["rm", "-f", "--volumes", nameOf("proxy")]);
      must([
        "run",
        "-d",
        "--name",
        nameOf("proxy"),
        "--network",
        `container:${nameOf("server")}`,
        "--user",
        "0:0",
        "--memory",
        "512m",
        // Let's Encrypt's address here is known to nobody's list of authorities.
        "-e",
        "SSL_CERT_FILE=/letsencrypt.crt",
        "-v",
        `${directory}/certificates/${LETS_ENCRYPT}.crt:/letsencrypt.crt:ro`,
        ...Object.entries(mounts).flatMap(([target, text], index) => {
          const file = path.join(recipeDirectory, String(index));

          fs.writeFileSync(file, text);
          return ["-v", `${file}:${target}:ro`];
        }),
        ...options,
        image === OLDEST || image === NEWEST ? packages(image) : image,
        ...command,
      ]);

      // Up once HOST's page comes through, with its certificate.
      const deadline = Date.now() + 90 * 1000;
      let seen;

      do {
        seen = visit(HOST, "4", hops, ["page"]);
      } while (typeof seen.page !== "object" && Date.now() < deadline);

      if (typeof seen.page !== "object") {
        throw new Error(
          `${JSON.stringify(seen)}\n${docker(["logs", nameOf("proxy")]).output}`,
        );
      }
    });

    test.each(
      Object.entries(recipe.opens).flatMap(([name, what]) => {
        return [
          [name, "4", what],
          [name, "6", what],
        ];
      }),
    )("%s over IPv%s arrives whole", (name, family, what) => {
      expect(visit(name, family, hops, what)).toEqual(
        asSent(name, addressesOf("internet")[family], what),
      );
    });

    if (recipe.opens[CUSTOM_DOMAIN]) {
      test("a domain OneUptime has not verified is served no certificate", () => {
        // The handshake is refused, or the connection closed.
        expect(visit(UNVERIFIED_DOMAIN, "4", hops, ["statusPage"])).toEqual({
          statusPage: expect.stringMatching(/^(EPROTO|ECONNRESET)$/),
        });
      });
    }
  });
});

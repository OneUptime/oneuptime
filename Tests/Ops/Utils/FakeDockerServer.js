"use strict";

/**
 * A server with OneUptime on Docker Compose, without Docker: its containers,
 * its images and a clock, for the scripts that start OneUptime
 * (StartBeside.test.js).
 *
 * `docker` on PATH does to the containers what Docker does. `sleep` moves the
 * clock on, so nothing here waits. After each command the server notes who
 * would have answered a visitor, which is what the tests look at.
 */

const fs = require("fs");
const path = require("path");

const PROJECT = "oneuptime";
// What the ingress asks Docker for: the containers with this name or alias.
const ASKED_FOR = "app";
// The image's health check, which asks its server whether it is ready.
const APP_IS_READY = "/usr/local/bin/oneuptime-healthcheck";

// Compose's own reading of the files, for the app and what it needs.
const composeConfig = (server) => {
  const app = server.services.app;

  return `name: ${PROJECT}
services:
  app:
    depends_on:
${app.needs
  .map((service) => {
    return `      ${service}:\n        condition: service_healthy\n        required: true\n`;
  })
  .join("")}    environment:
      APP_VERSION: ""
      image: not-this-one
    image: ${app.image}
    networks:
      oneuptime:
        aliases:
          - app
${app.needs
  .map((service) => {
    return `  ${service}:\n    depends_on:\n      not-this-one:\n        condition: service_started\n    image: ${server.services[service].image}\n`;
  })
  .join("")}networks:
  app:
    image: nor-this-one
volumes:
  app: {}
`;
};

// Compose starts these once the app is healthy, unless --no-deps leaves it out.
const WAIT_FOR_THE_APP = ["ingress", "probe-1"];

// How long it takes until nginx answers in the new container.
const INGRESS_STARTS_IN = 2;

// How often nginx asks Docker who there is (NGINX_RESOLVER_VALID).
const NGINX_LOOKS_EVERY = 5;

// How long nginx leaves an app that has refused it (fail_timeout), as an app does that is not ready.
const NGINX_FAIL_TIMEOUT = 10;

class Server {
  constructor(directory) {
    this.file = path.join(directory, "server.json");
    Object.assign(this, JSON.parse(fs.readFileSync(this.file, "utf8")));
  }

  save() {
    const { file, ...server } = this;
    fs.writeFileSync(file, JSON.stringify(server));
  }

  // How the release in this container behaves: { readyAfter, ends, unhealthyAfter, log }.
  release({ image }) {
    return Object.assign({ readyAfter: 3 }, this.releases[image]);
  }

  // Lets the seconds go by, and notes in `gaps` for how many in a row nobody was answered.
  wait(seconds) {
    for (let second = 0; second < seconds; second += 1) {
      const wasAway = this.isAway;

      this.clock += 1;
      this.isAway = this.answering().length === 0;
      if (this.isAway) {
        this.gaps.push(wasAway ? this.gaps.pop() + 1 : 1);
      }
    }
  }

  // `hasAlias`: whether Docker finds it by its service's name too.
  create(name, service, { isTemporary = false, hasAlias = !isTemporary } = {}) {
    const container = {
      id: `${service}-${(this.made += 1)}`,
      name,
      service,
      isTemporary,
      hasAlias,
      image: this.images[this.services[service].image],
      state: "created",
    };
    this.containers.push(container);

    return container;
  }

  start(container) {
    if (container.service === "ingress") {
      this.wait(INGRESS_STARTS_IN);
    }
    Object.assign(container, { state: "running", startedAt: this.clock });
    this.noteName(container);
  }

  /*
   * Ends a container, and notes in `askedInVain` one for the time being that
   * the ingress goes on sending requests to. The app's own container has its
   * name until its end; it refuses requests for some seconds first (beside.rs).
   */
  stop(container) {
    if (container.state !== "running") {
      return;
    }
    if (container.isTemporary && this.isAsked(container)) {
      this.askedInVain.push(container.name);
    }
    container.state = "exited";
    this.noteName(container);
  }

  rename(container, name) {
    container.name = name;
    this.noteName(container);
  }

  // Since when the ingress finds this container, or until when it found it.
  noteName(container) {
    const isFound =
      container.state === "running" &&
      (container.hasAlias || container.name === ASKED_FOR);
    if (isFound !== (container.foundSince !== undefined)) {
      container.foundSince = isFound ? this.clock : undefined;
      container.foundUntil = isFound ? undefined : this.clock;
    }
  }

  // Whether nginx sends requests to this container, as far as it knows by now.
  isAsked({ foundSince, foundUntil }) {
    const { state, startedAt } = this.usual("ingress") || {};
    if (state !== "running") {
      return false;
    }
    if (foundSince !== undefined) {
      return (
        foundSince <= startedAt || this.clock - foundSince > NGINX_LOOKS_EVERY
      );
    }

    return (
      foundUntil > startedAt && this.clock - foundUntil <= NGINX_LOOKS_EVERY
    );
  }

  // A container by its name or its id, as it is at this moment.
  container(which) {
    const container = this.containers.find(({ id, name }) => {
      return id === which || name === which;
    });
    if (!container) {
      return null;
    }

    // A release that ends does so each second; Docker gives it up after the third restart.
    const { ends } = this.release(container);
    const age = this.clock - container.startedAt;
    if (container.state === "running" && ends !== undefined && age > 3) {
      Object.assign(container, { state: "exited", exitCode: ends });
    }

    return container;
  }

  restartsOf(container) {
    return this.release(container).ends === undefined
      ? 0
      : Math.min(this.clock - container.startedAt, 3);
  }

  remove(which) {
    this.containers = this.containers.filter(({ id }) => {
      return id !== which.id;
    });
  }

  of(service) {
    return this.containers.filter((container) => {
      return container.service === service;
    });
  }

  // The service's own container, which docker compose up made.
  usual(service) {
    return this.of(service).find(({ isTemporary }) => {
      return !isTemporary;
    });
  }

  readySince(container) {
    const { readyAfter, ends } = this.release(container);
    const since = container.startedAt + readyAfter;

    return container.state === "running" &&
      ends === undefined &&
      since <= this.clock
      ? since
      : null;
  }

  health(container) {
    if (this.readySince(container) !== null) {
      return "healthy";
    }
    const { unhealthyAfter = Infinity } = this.release(container);

    return container.state !== "running" ||
      this.clock - container.startedAt >= unhealthyAfter
      ? "unhealthy"
      : "starting";
  }

  /*
   * The apps the ingress sends a visitor to, "<container> (<image>)": the
   * ready ones it knows. nginx leaves one that refused it before it was ready
   * alone for ten seconds, unless there is no other.
   */
  answering() {
    const asked = this.of("app").filter((container) => {
      return this.isAsked(container);
    });

    return asked
      .filter((container) => {
        const since = this.readySince(container);
        return (
          since !== null &&
          (asked.length === 1 ||
            since <= container.foundSince ||
            since <= this.usual("ingress").startedAt ||
            this.clock - since > NGINX_FAIL_TIMEOUT)
        );
      })
      .map(({ image, name }) => {
        return `${name} (${image})`;
      });
  }

  isUpToDate(container) {
    return (
      container.image === this.images[this.services[container.service].image] &&
      // To Compose 2.20 to 2.27, --no-deps makes another configuration.
      !(
        container.isWithoutDependencies &&
        this.compose >= 2.2 &&
        this.compose < 2.28
      )
    );
  }

  /*
   * docker compose up: first each changed container makes room for a new one,
   * then they start in their order, those that need the app once it is
   * healthy. Returns the exit status.
   */
  up(services, { hasDependencies = true } = {}) {
    const all = Object.keys(this.services).filter((service) => {
      const isNeeded = services.some((name) => {
        return (this.services[name].needs || []).includes(service);
      });
      return services.includes(service) || (hasDependencies && isNeeded);
    });
    for (const service of all) {
      const usual = this.usual(service);
      if (usual && !this.isUpToDate(usual)) {
        this.remove(usual);
      }
      if (!this.usual(service)) {
        this.create(`${PROJECT}-${service}-1`, service).isWithoutDependencies =
          !hasDependencies;
      }
    }

    for (const service of all) {
      const usual = this.usual(service);
      if (usual.state === "running") {
        continue;
      }
      if (hasDependencies && WAIT_FOR_THE_APP.includes(service)) {
        const app = this.usual("app");
        while (this.health(this.container(app.id)) === "starting") {
          this.wait(1);
        }
        if (this.health(app) !== "healthy") {
          return 1;
        }
      }
      if (!hasDependencies && this.compose >= 2.06 && this.compose < 2.1) {
        this.said = "no such service: app\n";
        return 1;
      }
      if (this.cannotStart[service]) {
        this.said = `${this.cannotStart[service]}\n`;
        return 1;
      }
      this.start(usual);
    }

    return 0;
  }
}

// `{{.State.Status}} {{if .State.Health}}...{{end}}`, as docker inspect fills it in.
const filledIn = (template, server, container) => {
  const values = {
    ".Name": `/${container.name}`,
    ".Image": container.image,
    ".RestartCount": server.restartsOf(container),
    ".HostConfig.NetworkMode": server.networkMode,
    ".State.Status": container.state,
    ".State.ExitCode": container.exitCode || 0,
    ".State.Health.Status": server.health(container),
    'index .Config.Labels "com.docker.compose.project"': PROJECT,
    'index .Config.Labels "com.docker.compose.oneoff"': container.isTemporary
      ? "True"
      : "False",
  };

  return template
    .replace(/\{\{if \.State\.Health\}\}(.*?)\{\{end\}\}/g, "$1")
    .replace(/\{\{(.*?)\}\}/g, (_match, field) => {
      if (!(field in values)) {
        throw new Error(`docker inspect: no value for ${field}`);
      }
      return String(values[field]);
    });
};

// The words of a command that are neither an option nor the value of one.
const wordsOf = (args, optionsWithValue) => {
  return args.filter((word, index) => {
    return !word.startsWith("-") && !optionsWithValue.includes(args[index - 1]);
  });
};

const compose = (server, [command, ...rest]) => {
  const words = wordsOf(rest, ["--timeout", "--name"]);

  switch (command) {
    case "config":
      return server.filesAreWrong
        ? { status: 1, stderr: "yaml: line 3: did not find expected key\n" }
        : { stdout: server.config || composeConfig(server) };
    case "ps": {
      const isAll = rest.includes("--all");
      return {
        stdout: words
          .flatMap((service) => {
            return server.of(service);
          })
          .filter(({ id, isTemporary }) => {
            const { state } = server.container(id);
            return isAll || (!isTemporary && state === "running");
          })
          .map(({ id }) => {
            return `${id}\n`;
          })
          .join(""),
      };
    }
    case "run": {
      const [, ...command] = rest.slice(rest.indexOf("app"));
      const fails = server.runFails || server.imageFails;
      if (fails) {
        return { status: 1, stderr: `${fails}\n` };
      }
      if (!rest.includes("--no-deps")) {
        throw new Error("Compose starts what the app needs once more");
      }
      if (command.length > 0) {
        if (!rest.includes("--rm")) {
          throw new Error("its container stays");
        }
        if (command[0] === "migrate") {
          const missing = server.services.app.needs.find((service) => {
            return server.readySince(server.usual(service)) === null;
          });
          if (missing) {
            return { status: 1, stderr: `${missing}: Connection refused\n` };
          }
          server.wait(server.migrations.take);
          return server.migrations.fail
            ? { status: 1, stderr: `${server.migrations.fail}\n` }
            : {};
        }
        return { stdout: "oneuptime 18.8.0\n" };
      }
      const container = server.create(rest[rest.indexOf("--name") + 1], "app", {
        isTemporary: true,
        hasAlias: rest.includes("--use-aliases"),
      });
      server.start(container);
      return { stdout: `${container.id}\n` };
    }
    case "up": {
      const status = server.up(
        words.length ? words : Object.keys(server.services),
        { hasDependencies: !rest.includes("--no-deps") },
      );
      return {
        status: status || (words.length ? 0 : server.commandFails),
        stderr: status ? server.said : "",
      };
    }
    default:
      throw new Error(`no such command here: docker compose ${command}`);
  }
};

const docker = (server, [command, ...rest]) => {
  if (command === "compose") {
    return compose(server, rest);
  }

  if (command === "image") {
    const id = server.isPulled ? server.images[rest[rest.length - 1]] : "";
    return id
      ? { stdout: `${id}\n` }
      : { status: 1, stderr: "No such image\n" };
  }

  // The new release by itself, with nothing of Compose's.
  if (command === "run") {
    return server.imageFails
      ? { status: 132, stderr: `${server.imageFails}\n` }
      : { stdout: "oneuptime 18.8.0\n" };
  }

  // docker container inspect <name>: whether any container of the server is called so.
  if (command === "container") {
    const name = rest[rest.length - 1];
    return server.container(name) || server.others.includes(name)
      ? { stdout: "[{}]\n" }
      : { status: 1, stderr: `Error: No such container: ${name}\n` };
  }

  const names = wordsOf(rest, ["--format", "--tail", "--restart"]);
  const container = server.container(names[0]);
  if (!container) {
    return { status: 1, stderr: `Error: No such container: ${names[0]}\n` };
  }

  switch (command) {
    case "inspect":
      return {
        stdout: `${filledIn(rest[rest.indexOf("--format") + 1], server, container)}\n`,
      };
    case "exec":
      if (names[1] === APP_IS_READY) {
        return { status: server.readySince(container) === null ? 1 : 0 };
      }
      return container.service === "ingress" && server.freeMemory !== null
        ? {
            stdout: `MemTotal:       8000000 kB\nMemFree:            100 kB\nMemAvailable:   ${server.freeMemory * 1000} kB\n`,
          }
        : { status: 127, stderr: `exec: "${names[1]}": not found\n` };
    case "logs":
      return { stderr: `${server.release(container).log || "listening"}\n` };
    case "start":
      server.start(container);
      return {};
    case "update":
      // A release that ends has done so by now.
      return server.release(container).ends === undefined
        ? {}
        : {
            status: 1,
            stderr: `Cannot update container ${container.id}: cannot update a stopped container\n`,
          };
    case "rename":
      if (server.cannotRename) {
        return { status: 1, stderr: `${server.cannotRename}\n` };
      }
      if (server.container(names[1]) || server.others.includes(names[1])) {
        return {
          status: 1,
          stderr: `The container name "/${names[1]}" is already in use\n`,
        };
      }
      server.rename(container, names[1]);
      return {};
    case "stop":
      for (const name of names) {
        server.stop(server.container(name));
      }
      return {};
    case "rm":
      if (container.state === "running" && !rest.includes("--force")) {
        return { status: 1, stderr: "cannot remove a running container\n" };
      }
      server.stop(container);
      server.remove(container);
      return {};
    default:
      throw new Error(`no such command here: docker ${command}`);
  }
};

// What `docker` and `sleep` on PATH run: main(<the server's folder>, <program>, <its arguments>).
const main = (directory, program, args) => {
  const server = new Server(directory);
  let answer = {};

  if (program === "sleep") {
    server.wait(Number(args[0]));
  } else {
    answer = docker(server, args);
  }
  server.events.push({
    command: [program, ...args].join(" "),
    answering: server.answering(),
  });
  server.save();

  // The test's own part: Ctrl-C at a command, for the script whose number `pid` holds.
  const { interruptAt } = server;
  if (interruptAt && server.events.at(-1).command.startsWith(interruptAt)) {
    process.kill(
      Number(fs.readFileSync(path.join(directory, "pid"), "utf8")),
      "SIGINT",
    );
  }
  process.stdout.write(answer.stdout || "");
  process.stderr.write(answer.stderr || "");
  process.exitCode = answer.status || 0;
};

/*
 * Makes the server in `directory`, with `bin/docker` and `bin/sleep`. The
 * release "old" runs on it and serves, and the images of "new" are pulled.
 * `facts` replaces what the server is by default, and `change` changes it then.
 */
const makeServer = (directory, { facts, change } = {}) => {
  const server = Object.assign(
    {
      clock: 100,
      made: 0,
      gaps: [],
      isAway: false,
      said: "",
      // The version of Compose: 2.06 is 2.6, 2.2 is 2.20.
      compose: 5.08,
      freeMemory: 4000,
      isPulled: true,
      services: {
        postgres: { image: "postgres:17" },
        clickhouse: { image: "clickhouse:26" },
        app: {
          image: "oneuptime/app:release",
          needs: ["clickhouse", "postgres"],
        },
        ingress: {
          image: "oneuptime/nginx:release",
          needs: ["app", "clickhouse", "postgres"],
        },
        "probe-1": {
          image: "oneuptime/probe:release",
          needs: ["app", "clickhouse", "ingress", "postgres"],
        },
      },
      images: {
        "postgres:17": "postgres",
        "clickhouse:26": "clickhouse",
        "oneuptime/app:release": "old-app",
        "oneuptime/nginx:release": "old-ingress",
        "oneuptime/probe:release": "old-probe",
      },
      // How a release behaves, by its image (Server.release).
      releases: {},
      networkMode: `${PROJECT}_oneuptime`,
      // The new release's: how many seconds they take, and what they say when they fail.
      migrations: { take: 1, fail: "" },
      // What Docker says when it starts a service's own container, by the service.
      cannotStart: {},
      containers: [],
      // The names of containers that are not OneUptime's.
      others: [],
      askedInVain: [],
      events: [],
    },
    facts,
  );
  fs.writeFileSync(path.join(directory, "server.json"), JSON.stringify(server));

  const world = new Server(directory);
  world.up(Object.keys(world.services));
  world.wait(60);
  world.gaps = [];
  Object.assign(world.images, {
    "oneuptime/app:release": "new-app",
    "oneuptime/nginx:release": "new-ingress",
    "oneuptime/probe:release": "new-probe",
  });
  if (change) {
    change(world);
  }
  world.save();

  fs.mkdirSync(path.join(directory, "bin"));
  for (const program of ["docker", "sleep"]) {
    fs.writeFileSync(
      path.join(directory, "bin", program),
      `#!${process.execPath}\nrequire(${JSON.stringify(__filename)}).main(${JSON.stringify(directory)}, ${JSON.stringify(program)}, process.argv.slice(2));\n`,
      { mode: 0o755 },
    );
  }

  return world;
};

module.exports = { Server, main, makeServer };

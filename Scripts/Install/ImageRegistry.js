// IMAGE_REGISTRY in config.env: the registry the compose files pull every
// image from, instead of Docker Hub (#12978).

/*
 * WHY
 *
 * The compose files named their images as Docker Hub does
 * (oneuptime/app:${APP_TAG}, postgres:15, ...), so a server that cannot
 * reach Docker Hub - inside a network with no route to the internet, or one
 * that pulls through Harbor, Artifactory or Nexus - had to edit them, and
 * every update then met those edits.
 *
 * Each image is written
 *
 *   ${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}oneuptime/app:${APP_TAG}
 *
 * so an empty IMAGE_REGISTRY, as config.example.env ships it, names the
 * image as before, and IMAGE_REGISTRY=registry.example.com names
 * registry.example.com/oneuptime/app:<tag>: the name
 * `bash air-gap.sh push --registry registry.example.com` gives it there, as
 * the Helm chart's global.imageRegistry reads it. backup.sh, restore.sh and
 * the off-site copy name their images the same way.
 *
 * Docker reads the part before the first / as a registry only when it has a
 * "." or a ":", or is localhost: IMAGE_REGISTRY=harbor would pull
 * docker.io/harbor/postgres:15 from Docker Hub. npm start and npm run doctor
 * say so, and stop at a value no image name can start with (https://, a
 * trailing /), which Compose would refuse with "invalid reference format".
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const IMAGE_REGISTRY_SETTING = "IMAGE_REGISTRY";

// What the compose files write in front of each image's name.
const REGISTRY_PREFIX = "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}";

const DOCS_URL =
  "https://oneuptime.com/docs/installation/air-gapped#use-your-own-registry";

// A registry as Docker's image names start with one: host[:port][/path].
const DOMAIN_COMPONENT = "(?:[A-Za-z0-9]|[A-Za-z0-9][A-Za-z0-9-]*[A-Za-z0-9])";
const HOST = `(?:${DOMAIN_COMPONENT}(?:\\.${DOMAIN_COMPONENT})*|\\[[0-9A-Fa-f:.]+\\])`;
const PATH_COMPONENT = "[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*";
const REGISTRY_NAME = new RegExp(
  `^${HOST}(?::[0-9]+)?(?:/${PATH_COMPONENT})*$`,
);
const SCHEME = /^[A-Za-z][A-Za-z0-9+.-]*:\/\//;

// config.env's IMAGE_REGISTRY, trimmed: "" for Docker Hub.
const imageRegistryOf = (settings) => {
  const value =
    settings && typeof settings.get === "function"
      ? settings.get(IMAGE_REGISTRY_SETTING)
      : (settings || {})[IMAGE_REGISTRY_SETTING];

  return String(value || "").trim();
};

// An image as a compose file writes it, without the prefix: "postgres:15".
const withoutRegistryPrefix = (image) => {
  return String(image || "")
    .split(REGISTRY_PREFIX)
    .join("");
};

// An image under the registry, as Compose names it: "registry.example.com/postgres:15".
const inRegistry = (image, registry) => {
  return registry ? `${registry}/${image}` : image;
};

/*
 * docker image ls's --filter arguments for OneUptime's own images
 * (oneuptime/app, probe, runner and nginx), Docker Hub's names and, when
 * config.env names a registry, the same under it: Docker matches either.
 */
const ownImageFilterArgs = (settings) => {
  const registry = imageRegistryOf(settings);

  return ["--filter", "reference=oneuptime/*"].concat(
    registry ? ["--filter", `reference=${registry}/oneuptime/*`] : [],
  );
};

/*
 * Whether Docker reads the value's first part as a registry, rather than
 * as an account on Docker Hub (Docker's own rule, in its reference
 * package): with a "." or a ":", localhost, or a capital letter.
 */
const namesARegistry = (value) => {
  const first = value.split("/")[0];

  return (
    /[.:]/.test(first) ||
    first === "localhost" ||
    first !== first.toLowerCase() ||
    /^\[/.test(first)
  );
};

/*
 * Pure: config.env's settings in, what npm start (Preflight.js) and npm run
 * doctor say of IMAGE_REGISTRY out, as [{ id, level, message }]: "stop"
 * for a value no image name can start with, "warn" for one Docker reads as
 * a Docker Hub account. Nothing for an empty one, or a registry.
 */
const imageRegistryFindings = (settings) => {
  const value = imageRegistryOf(settings);

  if (!value) {
    return [];
  }

  if (SCHEME.test(value)) {
    const bare = value.replace(SCHEME, "").replace(/\/+$/, "");

    return [
      {
        id: "image-registry-invalid",
        level: "stop",
        message: `IMAGE_REGISTRY in config.env is ${value}. Write the registry alone, without ${value.split("://")[0]}://, as images name it: IMAGE_REGISTRY=${bare || "registry.example.com"}. ${DOCS_URL}`,
      },
    ];
  }

  if (/\/$/.test(value)) {
    return [
      {
        id: "image-registry-invalid",
        level: "stop",
        message: `IMAGE_REGISTRY in config.env ends with a /, which would put two in front of every image's name. Write it without: IMAGE_REGISTRY=${value.replace(/\/+$/, "") || "registry.example.com"}.`,
      },
    ];
  }

  if (!REGISTRY_NAME.test(value)) {
    return [
      {
        id: "image-registry-invalid",
        level: "stop",
        message: `IMAGE_REGISTRY in config.env is ${value}, which no image's name can start with. Write the registry's name, with its port and a lowercase path if it has them, such as IMAGE_REGISTRY=registry.example.com:5000/oneuptime. ${DOCS_URL}`,
      },
    ];
  }

  if (!namesARegistry(value)) {
    const first = value.split("/")[0];

    return [
      {
        id: "image-registry-docker-hub-account",
        level: "warn",
        message: `IMAGE_REGISTRY in config.env is ${value}, which Docker reads as an account on Docker Hub, not as a registry: the images would come from docker.io/${value}/. Write the registry's full name, such as IMAGE_REGISTRY=${first}.example.com, or its port (${first}:5000); for a Docker Hub account, write docker.io/${value}.`,
      },
    ];
  }

  return [];
};

module.exports = {
  IMAGE_REGISTRY_SETTING,
  REGISTRY_PREFIX,
  DOCS_URL,
  imageRegistryOf,
  withoutRegistryPrefix,
  inRegistry,
  ownImageFilterArgs,
  namesARegistry,
  imageRegistryFindings,
};

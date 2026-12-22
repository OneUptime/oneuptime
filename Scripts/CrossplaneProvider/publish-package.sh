#!/usr/bin/env bash
#
# Pushes the packages build-package.sh wrote, as one multi-platform package,
# to each registry given, and with --sign signs each push by its digest:
#
#   bash Scripts/CrossplaneProvider/publish-package.sh --version 14.0.105 \
#     --repository ghcr.io/oneuptime/provider-oneuptime \
#     --repository docker.io/oneuptime/provider-oneuptime [--sign] [--input <dir>]
#
# With --from, it pushes none of this run's packages: it copies the package a
# registry has published already, by digest, to each --repository that lacks
# it. The release's Upbound Marketplace job uses it (#6618), so the
# marketplace gets the bytes GHCR and Docker Hub hold, never another build of
# the version:
#
#   bash Scripts/CrossplaneProvider/publish-package.sh --version 14.0.105 \
#     --from ghcr.io/oneuptime/provider-oneuptime \
#     --repository xpkg.upbound.io/oneuptime/provider-oneuptime [--sign]
#
# A --from registry is only read: nothing is pushed or signed there. When no
# --from registry has the version, nothing is pushed anywhere.
#
# With --extensions, each copy also gets the package extensions in a folder:
# the files the Upbound Marketplace shows on a version's listing, such as its
# icon, which it reads from nowhere else (not from the package's
# meta.crossplane.io/iconURI). The Upbound job gives it
# Scripts/CrossplaneProvider/extensions:
#
#   bash Scripts/CrossplaneProvider/publish-package.sh --version 14.0.105 \
#     --from ghcr.io/oneuptime/provider-oneuptime \
#     --repository xpkg.upbound.io/oneuptime/provider-oneuptime \
#     --extensions Scripts/CrossplaneProvider/extensions [--sign]
#
# Upbound's up CLI appends them (`up xpkg append`, on PATH): it writes a new
# index under the tag, the copied index with one more manifest, annotated
# io.crossplane.xpkg: xpkg-extensions, that holds a layer per folder (icons/).
# Every per-platform manifest stays the one the --from registry has, and that
# is checked once the index is written, so the copy runs the same bytes; only
# its index digest is new, and that digest is the one signed. A copy that has
# them keeps them: they are never appended again, and a copy that has them is
# the --from registry's package, not another package of the version.
# --extensions needs --from, so the registries a release publishes to first
# keep the package as it was built.
#
# The tag is v<version>: Crossplane resolves a package's versions, and the
# dependencies of a Configuration on it, as semantic versions with a v. The
# registries must be logged in to already (docker login); the crossplane CLI
# reads the same credentials.
#
# --sign signs with Sigstore's cosign, keyless, as the release signs its
# images (Scripts/GHA/sign_docker_images.sh): in GitHub Actions the
# certificate names the release workflow, which the job's OIDC token proves
# (the job needs id-token: write). --recursive signs the index and each
# platform's package, so either verifies:
#
#   cosign verify ghcr.io/oneuptime/provider-oneuptime:v<version> \
#     --certificate-identity \
#       https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
#     --certificate-oidc-issuer https://token.actions.githubusercontent.com
#
# A version a registry has is published, and is never pushed again (#11506).
# Crossplane resolves a package's tag to a digest when it installs it, so a
# second push, of packages built again, left the tag naming other bytes than
# the clusters that installed it run: the first 18.0.0 run published
# sha256:35cd1e05..., and the second run's push replaced it with
# sha256:de333107.... So each registry is asked first, and:
#   - no registry has the version: this run's packages are pushed to each;
#   - one has it: it is copied, by digest, to those that lack it, so every
#     registry holds the same package, and this run's packages go nowhere;
#   - every one has it: nothing is pushed.
# With --sign, each registry's package is then signed by its digest, as
# before: signing a published digest again changes nothing in the package,
# and finishes a run that pushed it and failed before it signed. A registry
# that cannot be asked stops the script before anything is pushed.
# Tests/Ops/CrossplanePackagePublishOnce.test.js runs it against stand-ins.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=../GHA/retry.sh
source "${ROOT}/Scripts/GHA/retry.sh"

VERSION=""
INPUT="${ROOT}/Crossplane/packages"
REPOSITORIES=()
# The registries given with --from: read for the package to copy, never written.
SOURCES=()
SIGN=false
# The folder of package extensions each copy gets (--extensions).
EXTENSIONS=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version) VERSION="$2"; shift 2 ;;
    --repository) REPOSITORIES+=("$2"); shift 2 ;;
    --from) SOURCES+=("$2"); shift 2 ;;
    --input) INPUT="$2"; shift 2 ;;
    --extensions) EXTENSIONS="$2"; shift 2 ;;
    --sign) SIGN=true; shift ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done

VERSION="${VERSION#v}"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "--version must be MAJOR.MINOR.PATCH, got '${VERSION}'." >&2
  exit 2
fi
if [[ ${#REPOSITORIES[@]} -eq 0 ]]; then
  echo "Give at least one --repository." >&2
  exit 2
fi
for source in "${SOURCES[@]}"; do
  for repository in "${REPOSITORIES[@]}"; do
    if [[ "$source" == "$repository" ]]; then
      echo "${source} is given with both --from and --repository: a --from registry is only read." >&2
      exit 2
    fi
  done
done
if [[ -n "$EXTENSIONS" ]]; then
  if [[ ${#SOURCES[@]} -eq 0 ]]; then
    echo "--extensions needs --from: only a copy gets package extensions, and the registries the package was published to first keep it as it was built." >&2
    exit 2
  fi
  if [[ ! -d "$EXTENSIONS" ]]; then
    echo "--extensions ${EXTENSIONS} is not a folder." >&2
    exit 2
  fi
  EXTENSIONS="$(cd "$EXTENSIONS" && pwd)"
fi
# With --from, only a published package is copied: nothing is pushed with
# the crossplane CLI, and this run's packages are not read.
tools=(docker python3)
if [[ ${#SOURCES[@]} -eq 0 ]]; then
  tools+=(crossplane)
fi
if [[ -n "$EXTENSIONS" ]]; then
  tools+=(up)
fi
if [[ "$SIGN" == true ]]; then
  tools+=(cosign)
fi
for tool in "${tools[@]}"; do
  command -v "$tool" >/dev/null || { echo "$tool is not on PATH." >&2; exit 1; }
done

package_files=""
if [[ ${#SOURCES[@]} -eq 0 ]]; then
  shopt -s nullglob
  files=("${INPUT}"/provider-oneuptime-*.xpkg)
  if [[ ${#files[@]} -eq 0 ]]; then
    echo "No packages in ${INPUT}: run build-package.sh first." >&2
    exit 1
  fi
  package_files="$(IFS=','; echo "${files[*]}")"
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# The digest a tag names, written to <file>: a tag can move, a digest cannot,
# so the signature is made for the digest. <file>.json keeps the index the
# digest is of, with the manifest of each platform.
resolve_digest() {
  local ref="$1" file="$2"
  rm -f "$file"
  docker buildx imagetools inspect "$ref" --format '{{json .Manifest}}' >"${file}.json" || return 1
  python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["digest"])' "${file}.json" >"$file" || return 1
  [[ "$(cat "$file")" == sha256:* ]]
}

# Whether a registry has <ref>: 0 when it does (its digest in <file>), 1 when
# it answers that it has not. Transient errors are retried, and shown;
# anything else it answers stops the script, before anything is pushed.
lookup() {
  local ref="$1" file="$2" status=0
  retry_registry_read "lookup of ${ref}" resolve_digest "$ref" "$file" \
    2>"${WORK_DIR}/lookup.log" || status=$?
  if (( status == 0 )); then
    cat "${WORK_DIR}/lookup.log" >&2
    return 0
  fi
  if grep -qF "${ref}: not found" "${WORK_DIR}/lookup.log"; then
    return 1
  fi
  cat "${WORK_DIR}/lookup.log" >&2
  echo "Could not tell whether ${ref} is published, so nothing was pushed." >&2
  exit 1
}

# How the index resolve_digest left in <file>.json stands to the package
# copied, whose index is in ${WORK_DIR}/source.json:
#   same      it is that index;
#   extended  it is that index with the package extensions `up xpkg append`
#             adds: each of its manifests, as it is, and one more, annotated
#             io.crossplane.xpkg: xpkg-extensions, of no platform;
#   other     it is another package of the version.
index_against_source() {
  python3 - "${1}.json" "${WORK_DIR}/source.json" <<'PY'
import json
import sys

index, source = (json.load(open(path)) for path in sys.argv[1:3])


def is_extensions(manifest):
    annotations = manifest.get("annotations") or {}
    return annotations.get("io.crossplane.xpkg") == "xpkg-extensions"


def described(manifests):
    return sorted(json.dumps(manifest, sort_keys=True) for manifest in manifests)


manifests = index.get("manifests") or []
extensions = [manifest for manifest in manifests if is_extensions(manifest)]
platforms = [manifest for manifest in manifests if not is_extensions(manifest)]
if index["digest"] == source["digest"]:
    print("same")
elif (
    len(extensions) == 1
    and "platform" not in extensions[0]
    and platforms
    and described(platforms) == described(source.get("manifests") or [])
):
    print("extended")
else:
    print("other")
PY
}

# What each registry has of the version, before anything is pushed. A --from
# registry is asked first, and the first that has the version holds the
# package copied: the registries given with --repository are held to it.
declare -A published=()
source_ref=""
for source in "${SOURCES[@]}"; do
  ref="${source}:v${VERSION}"
  if lookup "$ref" "${WORK_DIR}/published"; then
    source_ref="${source}@$(cat "${WORK_DIR}/published")"
    cp "${WORK_DIR}/published.json" "${WORK_DIR}/source.json"
    echo "${ref} is ${source_ref##*@}: that package is copied to each registry that lacks it."
    break
  fi
  echo "${ref} is not published."
done
if [[ ${#SOURCES[@]} -gt 0 && -z "$source_ref" ]]; then
  echo "No --from registry has v${VERSION}, so nothing was pushed: with --from, only a published package is copied." >&2
  exit 1
fi
for repository in "${REPOSITORIES[@]}"; do
  ref="${repository}:v${VERSION}"
  if lookup "$ref" "${WORK_DIR}/published"; then
    published["$repository"]="$(cat "${WORK_DIR}/published")"
    echo "${ref} is published already (${published[$repository]}): it is not pushed again."
    if [[ -z "$source_ref" ]]; then
      source_ref="${repository}@${published[$repository]}"
      cp "${WORK_DIR}/published.json" "${WORK_DIR}/source.json"
    elif [[ "${published[$repository]}" != "${source_ref##*@}" ]]; then
      # A copy with package extensions has an index of its own, around the
      # same per-platform manifests: the same package.
      if [[ "$(index_against_source "${WORK_DIR}/published")" == extended ]]; then
        echo "${ref} is ${source_ref}'s package with package extensions: the same manifest for each platform."
      else
        echo "::warning title=Crossplane package::${ref} is ${published[$repository]}, and ${source_ref} is another package of the same version. Both stay as they are: a published package is never changed."
      fi
    fi
  else
    echo "${ref} is not published yet."
  fi
done

# Gives the copy at <ref> the package extensions in $EXTENSIONS, once: a copy
# that has them keeps them, and another package of the version gets none.
append_extensions() {
  local repository="$1" ref="$2" state
  retry_with_backoff "digest of ${ref}" resolve_digest "$ref" "${WORK_DIR}/index"
  state="$(index_against_source "${WORK_DIR}/index")"
  if [[ "$state" == extended ]]; then
    echo "${ref} has its package extensions already ($(cat "${WORK_DIR}/index")): they are not appended again."
    return 0
  fi
  if [[ "$state" == other ]]; then
    echo "${ref} is another package than ${source_ref}, so no package extensions are appended to it."
    return 0
  fi
  echo "Appending the package extensions in ${EXTENSIONS} to ${ref}."
  # Onto the copied index, by its digest, so a retry appends them to that
  # package, never to what an earlier try left under the tag.
  retry_with_backoff "append of the package extensions to ${ref}" \
    env DO_NOT_TRACK=true up xpkg append --extensions-root="$EXTENSIONS" \
      --destination="$ref" "${repository}@${source_ref##*@}"
  retry_with_backoff "digest of ${ref}" resolve_digest "$ref" "${WORK_DIR}/index"
  if [[ "$(index_against_source "${WORK_DIR}/index")" != extended ]]; then
    echo "${ref} is $(cat "${WORK_DIR}/index") after the append, which is not ${source_ref}'s manifest for each platform and the package extensions, so it is not signed." >&2
    exit 1
  fi
  echo "${ref} is $(cat "${WORK_DIR}/index"): ${source_ref}'s manifest for each platform, and the package extensions."
}

for repository in "${REPOSITORIES[@]}"; do
  ref="${repository}:v${VERSION}"
  echo "==> ${ref}"
  if [[ -n "${published[$repository]:-}" ]]; then
    :
  elif [[ -n "$source_ref" ]]; then
    # The package another registry has, byte for byte: never this run's,
    # which may be another build of the version.
    echo "Copying ${source_ref} to ${ref}, so every registry holds the same package."
    retry_with_backoff "copy of ${source_ref} to ${ref}" \
      docker buildx imagetools create --tag "$ref" "$source_ref"
    retry_with_backoff "digest of ${ref}" resolve_digest "$ref" "${WORK_DIR}/digest"
    if [[ "$(cat "${WORK_DIR}/digest")" != "${source_ref##*@}" ]]; then
      echo "${ref} is $(cat "${WORK_DIR}/digest") after the copy, not ${source_ref##*@}." >&2
      exit 1
    fi
  else
    retry_with_backoff "push of ${ref}" \
      crossplane xpkg push --package-files="$package_files" "$ref"
  fi
  if [[ -n "$EXTENSIONS" ]]; then
    append_extensions "$repository" "$ref"
  fi
  if [[ "$SIGN" == true ]]; then
    retry_with_backoff "digest of ${ref}" resolve_digest "$ref" "${WORK_DIR}/digest"
    digest="$(cat "${WORK_DIR}/digest")"
    retry_with_backoff "signature for ${ref}" \
      cosign sign --yes --recursive "${repository}@${digest}"
    echo "Signed ${ref} (${digest})"
  fi
done

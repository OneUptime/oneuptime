# Refreshes the Alpine OS packages of a third-party Alpine image that
# images.json pins (SOURCE) with `apk upgrade --no-cache`, so marketplace
# vulnerability scans (Microsoft Defender on Azure, Artifact Analysis on
# Google Cloud) do not reject a release over OS CVEs fixed in Alpine since
# upstream built the image (e.g. busybox, zlib, openssl).
#
# mirror-images.sh builds this FROM SOURCE instead of copying it (build.py,
# BUILT_IMAGES), leaving ENTRYPOINT, CMD, USER, ENV and everything else
# inherited from SOURCE unchanged.
ARG SOURCE

FROM ${SOURCE}

RUN set -eux; \
    if ! command -v apk >/dev/null; then \
        echo "alpine-upgrade.Dockerfile takes an Alpine image: pin an -alpine tag in images.json." >&2; \
        exit 1; \
    fi; \
    apk upgrade --no-cache

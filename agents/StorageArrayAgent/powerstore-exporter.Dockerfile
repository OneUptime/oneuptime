# Dell's PowerStore Metrics Exporter (github.com/dell/powerstore-metrics-exporter,
# Apache-2.0), as the OneUptime Storage Array Agent runs it for a Dell
# PowerStore. Dell publishes the exporter as a release binary, not as an image,
# and its README builds the image from the binary on busybox, which is what this
# does. The base is Docker Hub's official busybox, pinned by version and manifest
# digest because quay.io/prometheus/busybox-linux-amd64 does not retain the old
# digest after its `latest` tag moves. The binary of the release pinned below is
# checked against its SHA-256 before it is used. The binary is statically linked
# (x86-64), so the image needs nothing else.
#
# docker-compose.yml builds this image the first time the `powerstore` profile
# starts, and again only when its image tag changes: the tag is the pinned
# release and this file's revision (1.0.3-4), so change it with any change
# here. The exporter's config, which holds the PowerStore user's password, is
# never part of the image: the compose service writes it from .env to a tmpfs
# when the container starts.
#
# Move this pin only together with a new recording of the exporter's output
# (packages/Common/Tests/Fixtures/DellPowerStoreExporter, see its README): the
# release, its SHA-256 and the image tag in docker-compose.yml move together.
FROM busybox:1.37.0@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec

# powerstore-metrics-exporter_v1.0.3: commit 564df4d, 5 February 2026. Dell
# publishes the binary's SHA-1 beside it
# (c2524cc773679965c575b5001c65a909e65c1ba6); this is its SHA-256.
ADD https://github.com/dell/powerstore-metrics-exporter/releases/download/powerstore-metrics-exporter_v1.0.3/powerstore-metrics-exporter /powerstore-exporter/powerstore-metrics-exporter

RUN echo "1b7996e11d8b4e3dd09d3145738aa87aac7a3959470c8b531f71999229d470fc  /powerstore-exporter/powerstore-metrics-exporter" | sha256sum -c - \
 && chmod 0555 /powerstore-exporter/powerstore-metrics-exporter

# The exporter needs no privileges: it listens on 9010 and writes only its
# config and the bulk metrics archive, both on the tmpfs the compose service
# mounts at /tmp.
USER 65534:65534

EXPOSE 9010

ENTRYPOINT ["/powerstore-exporter/powerstore-metrics-exporter"]

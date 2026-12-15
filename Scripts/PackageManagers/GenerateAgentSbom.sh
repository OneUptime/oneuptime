#!/usr/bin/env bash
#
# Deterministic CycloneDX 1.6 SBOM generator for oneuptime-agent release
# artifacts: the same bytes for the same input and commit timestamp (#11466).
#
#   SBOM_TIMESTAMP=<RFC 3339 time> GenerateAgentSbom.sh <syft-target> <document>
#
# syft writes a random serial number and the time it ran into every SBOM it
# makes, and has no setting for either. This keeps every byte syft wrote
# except those two: the timestamp is SBOM_TIMESTAMP, and the serial number is
# a UUIDv5 of everything else in the document, so repeated builds of the same
# commit produce identical SBOM bytes and identical checksums.

set -euo pipefail

if [ "$#" -ne 2 ] || [ -z "${SBOM_TIMESTAMP:-}" ]; then
	echo "Usage: SBOM_TIMESTAMP=<RFC 3339 time> GenerateAgentSbom.sh <syft-target> <document>" >&2
	exit 2
fi

for tool in syft python3; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "GenerateAgentSbom: $tool is not installed" >&2
		exit 1
	fi
done

# CycloneDX 1.6, named explicitly so Grype can always read it (#13141).
syft "$1" --output "cyclonedx-json@1.6=$2"

python3 - "$2" "$SBOM_TIMESTAMP" <<'PYTHON'
import hashlib
import json
import re
import sys
import uuid

path, timestamp = sys.argv[1], sys.argv[2]
with open(path, encoding="utf-8") as document:
    text = document.read()

SERIAL = re.compile(r'"serialNumber":"urn:uuid:[0-9a-fA-F-]{36}"')
TIMESTAMP = re.compile(r'"metadata":\{"timestamp":"[^"]*"')
if len(SERIAL.findall(text)) != 1 or len(TIMESTAMP.findall(text)) != 1:
    sys.exit(f"GenerateAgentSbom: {path} is not the CycloneDX document syft writes")

body = TIMESTAMP.sub(
    lambda match: '"metadata":{"timestamp":' + json.dumps(timestamp), text
)
serial = uuid.uuid5(
    uuid.NAMESPACE_URL,
    "https://oneuptime.com/sbom/sha256/"
    + hashlib.sha256(SERIAL.sub('"serialNumber":""', body).encode("utf-8")).hexdigest(),
)
result = SERIAL.sub(lambda match: f'"serialNumber":"{serial.urn}"', body)

parsed = json.loads(result)
if parsed.get("serialNumber") != serial.urn or parsed.get("metadata", {}).get("timestamp") != timestamp:
    sys.exit(f"GenerateAgentSbom: could not set the serial number and time of {path}")

with open(path, "w", encoding="utf-8") as document:
    document.write(result)
PYTHON

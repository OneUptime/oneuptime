#!/usr/bin/env python3
"""The ingress image's certificate sidecar copies the certificates the app hands it, and nginx serves them by name.

Starts the ingress image (packages/Nginx/Dockerfile.tpl, oneuptime/nginx) with the environment
Docker Compose gives the ingress (docker-compose.yml, with config.example.env's settings, as
Tests/Ops/IngressLowRamRuntime.test.js starts it), beside a stand-in for the app on this machine. The stand-in answers POST /api/ingress/certificates as the app does
(packages/App/API/IngressCertificates.ts): one JSON object a line, and the set's ETag on the last
line, only for the image's ONEUPTIME_SECRET in the cluster key header. Its set primary-host holds
a certificate for HOST, and its set custom-domains one for a custom domain, both made for this run
with openssl. Then it waits, for at most three minutes, for:

  - the sidecar to have asked for both sets, and its /status/ready to answer 200: nginx answers,
    and each set has been copied once;
  - the four files nginx reads, as the stand-in sent them: ServerCerts/<HOST>.crt and .key, and
    StatusPageCerts/<domain>.crt and .key, in /etc/nginx/certs, each key 0600 and owned by nginx;
  - nginx, on its HTTPS port, to serve each certificate for its name: a TLS handshake that names
    HOST gets HOST's certificate (not the placeholder nginx starts with), and one that names the
    custom domain gets the domain's.

Usage: check_image_ingress_certificates.py IMAGE [DOCKER_RUN_FLAG ...]

The flags after the image go to `docker run`. Needs Docker with Compose, openssl, Python 3.8 or
later, and this repository's checkout around the script. The container is removed afterwards, and
its log printed when the check fails.
"""

import hashlib
import json
import os
import secrets
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

WAIT_SECONDS = 180

# The checkout this script is in: rust/scripts/<this>.
REPOSITORY = Path(__file__).resolve().parents[2]

HOST = "oneuptime.ingress-check.example"
CUSTOM_DOMAIN = "status.ingress-check.example"

# Where the sidecar writes them, in the container (rust/crates/ou-ingress).
CERTIFICATES = "/etc/nginx/certs"
FILES = {
    "primary-host": f"{CERTIFICATES}/ServerCerts/{HOST}",
    "custom-domains": f"{CERTIFICATES}/StatusPageCerts/{CUSTOM_DOMAIN}",
}

# nginx's HTTPS port, and the sidecar's status port, in the container.
HTTPS_PORT = 7850
STATUS_PORT = 7851


def made_certificate(directory, name):
    """A self-signed certificate for `name` and its key, in PEM, made with openssl."""
    certificate = os.path.join(directory, f"{name}.crt")
    key = os.path.join(directory, f"{name}.key")
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "2",
            "-subj",
            f"/CN={name}",
            "-addext",
            f"subjectAltName=DNS:{name}",
            "-keyout",
            key,
            "-out",
            certificate,
        ],
        check=True,
        capture_output=True,
        timeout=60,
    )
    with open(certificate, encoding="ascii") as certificate_file, open(
        key, encoding="ascii"
    ) as key_file:
        return {"domain": name, "certificate": certificate_file.read(), "key": key_file.read()}


class StandIn:
    """The app's route for the ingress's certificates, and what the sidecar asked it."""

    def __init__(self, secret, sets):
        self.secret = secret
        self.sets = sets
        self.lock = threading.Lock()
        self.asked = []
        self.refused = []

    def lines(self, name, etag):
        """The lines of the answer for set `name`, to a request that sent `etag`."""
        certificates = self.sets[name]
        current = hashlib.sha256(json.dumps(certificates).encode()).hexdigest()
        if etag == current:
            return [{"end": True, "etag": current, "unchanged": True, "count": 0}]
        return certificates + [
            {"end": True, "etag": current, "unchanged": False, "count": len(certificates)}
        ]

    def record(self, asked=None, refused=None):
        with self.lock:
            if asked:
                self.asked.append(asked)
            if refused:
                self.refused.append(refused)

    def seen(self):
        with self.lock:
            return list(self.asked), list(self.refused)


def handler_for(stand_in):
    class Handler(BaseHTTPRequestHandler):
        def answer(self, status, body, content_type="application/json"):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            if self.path != "/api/ingress/certificates":
                self.answer(404, b'{"message":"Page not found"}')
                return
            presented = self.headers.get("clusterkey")
            if presented != stand_in.secret:
                # What was wrong with it, never the key itself.
                stand_in.record(
                    refused="no cluster key"
                    if presented is None
                    else f"a cluster key of {len(presented)} characters that is not ONEUPTIME_SECRET"
                )
                self.answer(401, b'{"message":"Invalid cluster key"}')
                return
            try:
                request = json.loads(body or b"{}")
            except ValueError:
                request = {}
            name = request.get("set") if isinstance(request, dict) else None
            if name not in stand_in.sets:
                self.answer(400, b'{"message":"Name the set of certificates."}')
                return
            stand_in.record(asked=name)
            lines = stand_in.lines(name, request.get("etag") or "")
            ndjson = "".join(f"{json.dumps(line)}\n" for line in lines).encode()
            self.answer(200, ndjson, "application/x-ndjson; charset=utf-8")

        def log_message(self, *args):
            pass

    return Handler


def config_example_settings():
    """config.example.env's KEY=value settings, last assignment winning, as Tests/Ops reads them."""
    settings = {}
    for line in (REPOSITORY / "config.example.env").read_text(encoding="utf-8").split("\n"):
        trimmed = line.strip()
        if not trimmed or trimmed.startswith("#") or "=" not in trimmed:
            continue
        name, value = (part.strip() for part in trimmed.split("=", 1))
        if len(value) >= 2 and value[0] in "\"'" and value[-1] == value[0]:
            value = value[1:-1]
        settings[name] = value
    return settings


def compose_environment():
    """The ingress's environment as Docker Compose gives it: docker-compose.yml, with
    config.example.env's settings (and a database password of this run's: the stand-in for the app
    is all the ingress talks to)."""
    rendered = subprocess.run(
        [
            "docker",
            "compose",
            "--project-directory",
            str(REPOSITORY),
            "-f",
            str(REPOSITORY / "docker-compose.yml"),
            "config",
            "--format",
            "json",
        ],
        cwd=REPOSITORY,
        env={**os.environ, **config_example_settings(), "DATABASE_PASSWORD": secrets.token_hex(12)},
        capture_output=True,
        text=True,
        timeout=120,
        check=True,
    )
    environment = json.loads(rendered.stdout)["services"]["ingress"]["environment"]
    return {name: value for name, value in environment.items() if value is not None}


def docker(*args, timeout=120):
    return subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout)


def is_running(name):
    state = docker("inspect", "--format", "{{.State.Running}}", name)
    return state.stdout.strip() == "true"


def published_port(name, port):
    """The port of this machine that the container's `port` is published on."""
    answer = docker("port", name, f"{port}/tcp").stdout.split()
    return int(answer[0].rsplit(":", 1)[1]) if answer else None


def is_ready(port):
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/status/ready", timeout=5) as answer:
            return answer.status == 200
    except (OSError, urllib.error.URLError):
        return False


def served_certificate(port, name):
    """The SHA-256 of the certificate nginx serves for `name`, or None while it serves none."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=5) as connection:
            with context.wrap_socket(connection, server_hostname=name) as tls:
                return hashlib.sha256(tls.getpeercert(binary_form=True)).hexdigest()
    except (OSError, ssl.SSLError):
        return None


def fingerprint(pem):
    return hashlib.sha256(ssl.PEM_cert_to_DER_cert(pem)).hexdigest()


def file_in(name, path):
    """A file of the container: its mode and owner, and its text, or None when it is not there."""
    stat = docker("exec", name, "stat", "-c", "%a %U", path)
    if stat.returncode != 0:
        return None
    return stat.stdout.strip(), docker("exec", name, "cat", path).stdout


def problems_with(name, sets, stand_in, status_port, https_port):
    """What is not yet as it should be: an empty list once everything is."""
    problems = []
    asked, refused = stand_in.seen()
    for refusal in refused:
        problems.append(f"the sidecar presented {refusal}")
    for set_name in sets:
        if set_name not in asked:
            problems.append(f"the sidecar has not asked for the set {set_name}")
    if not is_ready(status_port):
        problems.append("/status/ready does not answer 200")
    for set_name, (certificate,) in sets.items():
        on_disk = []
        for extension, text, mode in [
            ("crt", certificate["certificate"], None),
            ("key", certificate["key"], "600 nginx"),
        ]:
            path = f"{FILES[set_name]}.{extension}"
            found = file_in(name, path)
            if found is None:
                on_disk.append(f"{path} is not there")
            elif found[1] != text:
                on_disk.append(f"{path} is not the {extension} the app sent")
            elif mode and found[0] != mode:
                on_disk.append(f"{path} has mode and owner {found[0]}, not {mode}")
        problems.extend(on_disk)
        # nginx is asked only once the files are there, so it never reads them half written.
        if on_disk:
            continue
        served = served_certificate(https_port, certificate["domain"])
        wanted = fingerprint(certificate["certificate"])
        if served != wanted:
            problems.append(
                f"nginx serves {certificate['domain']} "
                + ("no certificate" if served is None else f"a certificate of SHA-256 {served}")
                + f", not the one the app sent ({wanted})"
            )
    return problems


def main(argv):
    if len(argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    image, run_flags = argv[1], argv[2:]

    try:
        compose = compose_environment()
    except (OSError, subprocess.SubprocessError) as error:
        said = (getattr(error, "stderr", None) or "").strip()
        print(f"Docker Compose did not render the ingress's environment: {error} {said}", file=sys.stderr)
        return 1
    secret = secrets.token_hex(16)
    with tempfile.TemporaryDirectory(prefix="ingress-certificates-") as directory:
        sets = {
            "primary-host": [made_certificate(directory, HOST)],
            "custom-domains": [made_certificate(directory, CUSTOM_DOMAIN)],
        }
        stand_in = StandIn(secret, sets)
        server = ThreadingHTTPServer(("0.0.0.0", 0), handler_for(stand_in))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        # Compose's, but for what points the ingress at the stand-in, with HTTPS on.
        environment = {
            **compose,
            "HOST": HOST,
            "PROVISION_SSL": "true",
            "ONEUPTIME_SECRET": secret,
            "SERVER_APP_HOSTNAME": "host.docker.internal",
            "APP_PORT": str(server.server_address[1]),
            "PORT": str(STATUS_PORT),
        }
        multiline = sorted(name for name, value in environment.items() if "\n" in str(value))
        if multiline:
            server.shutdown()
            print(f"An env file cannot hold the values of {', '.join(multiline)}.", file=sys.stderr)
            return 1
        env_file = os.path.join(directory, "ingress.env")
        with open(os.open(env_file, os.O_WRONLY | os.O_CREAT, 0o600), "w", encoding="utf-8") as file:
            file.write("".join(f"{name}={value}\n" for name, value in environment.items()))
        name = f"oneuptime-ingress-certificates-{secrets.token_hex(4)}"
        started = docker(
            "run",
            "-d",
            "--name",
            name,
            "--add-host",
            "host.docker.internal:host-gateway",
            "--publish",
            f"127.0.0.1::{HTTPS_PORT}",
            "--publish",
            f"127.0.0.1::{STATUS_PORT}",
            "--env-file",
            env_file,
            *run_flags,
            image,
        )
    if started.returncode != 0:
        server.shutdown()
        print(f"The ingress did not start: {started.stderr.strip()}", file=sys.stderr)
        return 1
    problems = []
    try:
        status_port = published_port(name, STATUS_PORT)
        https_port = published_port(name, HTTPS_PORT)
        deadline = time.monotonic() + WAIT_SECONDS
        while True:
            if status_port is None or https_port is None:
                problems.append("Docker published no port for its status checks or for HTTPS")
                break
            if not is_running(name):
                problems.append("the ingress stopped")
                break
            problems = problems_with(name, sets, stand_in, status_port, https_port)
            if not problems:
                break
            if time.monotonic() >= deadline:
                problems.append(f"not all of this within {WAIT_SECONDS} seconds")
                break
            time.sleep(2)
        logs = docker("logs", name)
    finally:
        docker("rm", "-f", "-v", name)
        server.shutdown()

    run_as = f"Docker Compose's environment for the ingress ({len(environment)} settings)"
    if run_flags:
        run_as += f" and {' '.join(run_flags)}"
    if problems:
        print(f"The ingress in {image}, run with {run_as}:", file=sys.stderr)
        for problem in problems:
            print(f"  - {problem}", file=sys.stderr)
        print(f"Its log:\n{logs.stdout}{logs.stderr}", file=sys.stderr)
        return 1
    print(
        f"The ingress in {image}, run with {run_as}, copied the app's certificates for {HOST} and "
        f"{CUSTOM_DOMAIN} to {CERTIFICATES}, and nginx serves each for its name."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

#!/usr/bin/env python3
"""The Rust app image's pg_dump and pg_restore 16, 17 and 18 run, and dump and restore.

Admin Dashboard > Settings > Backups dumps a database with the oldest pg_dump at least as
new as its server, and restores it with the pg_restore beside it
(ee/Rust/ou-ee/src/postgres_tools.rs), so the image carries one set per PostgreSQL
major a server may run, in /usr/lib/postgresql/<major>/bin (rust/Dockerfile.app's
postgres-tools stage). For each major, as the image's own user:

  - pg_dump and pg_restore answer --version with that major: each starts, with every
    library it loads in the image;
  - they load the libraries below and no other: one more is one more that a scanner finds
    vulnerabilities in, as it did in Kerberos' and LDAP's (#22128);
  - the image's package records, where a scanner reads what is in it, have the package they
    are of, in the version they answer with, and name every file the stage brings;
  - against a PostgreSQL server of that major, in a container of its own, pg_dump dumps a
    database (custom format, over the network, by the server's name) and pg_restore
    restores the dump into another, which then holds the dumped rows. Both check the
    server's certificate.

Usage: check_image_postgres_tools.py IMAGE

Needs Docker, openssl and Python 3.8 or later. The servers come from POSTGRES_SERVER_IMAGE
(mirror.gcr.io/library/postgres:<major>-alpine by default, <major> filled in). Every
container and the network it makes are removed afterwards; a server's log is printed when
its check fails.
"""

import io
import os
import re
import secrets
import subprocess
import sys
import tarfile
import tempfile
import time

MAJORS = (16, 17, 18)
TOOLS = ("pg_dump", "pg_restore")
# What the stage brings for them, and what distroless has.
BROUGHT = {"libpq.so.5", "liblz4.so.1"}
LIBRARIES = BROUGHT | {
    "libc.so.6",
    "libcrypto.so.3",
    "libm.so.6",
    "libssl.so.3",
    "libz.so.1",
    "libzstd.so.1",
}
SERVER_IMAGE = os.environ.get(
    "POSTGRES_SERVER_IMAGE", "mirror.gcr.io/library/postgres:{major}-alpine"
)
# A server pulled and initializing on a busy machine.
READY_SECONDS = 180
# Each docker command: a pull of the server's image takes the longest.
COMMAND_SECONDS = 600
ROWS = 3


def docker(*args, stdin=None, check=True):
    """Runs docker with args, raising when it fails and check is set: the finished process."""
    done = subprocess.run(
        ["docker", *args],
        input=stdin,
        capture_output=True,
        timeout=COMMAND_SECONDS,
    )
    if check and done.returncode != 0:
        raise RuntimeError(
            "docker {} exited {}: {}".format(
                " ".join(args[:4]),
                done.returncode,
                done.stderr.decode(errors="replace").strip(),
            )
        )
    return done


def tool_path(major, tool):
    return "/usr/lib/postgresql/{}/bin/{}".format(major, tool)


def package_records(image):
    """The image's package records by name. A package's files are in <name>.md5sums."""
    container = docker("create", image, "none").stdout.decode().strip()
    try:
        archive = docker("cp", container + ":/var/lib/dpkg/status.d/.", "-").stdout
    finally:
        docker("rm", container, check=False)
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        return {
            os.path.basename(entry.name): files.extractfile(entry).read().decode()
            for entry in files
            if entry.isfile()
        }


def check_libraries(image, major, tool):
    """The tool loads the libraries it needs, and no other."""
    # glibc's loader answers with them, and does not start the tool.
    said = docker(
        "run",
        "--rm",
        "--network",
        "none",
        "-e",
        "LD_TRACE_LOADED_OBJECTS=1",
        "--entrypoint",
        tool_path(major, tool),
        image,
    ).stdout.decode(errors="replace")
    loads = set(re.findall(r"^\s*(\S+) => ", said, re.MULTILINE))
    if loads != LIBRARIES:
        raise RuntimeError(
            "{} loads {}, not {}".format(tool_path(major, tool), sorted(loads), sorted(LIBRARIES))
        )


def check_versions(image, major, records):
    """Each tool of the major answers --version with that major, and is in the records."""
    package = "postgresql-client-{}".format(major)
    for tool in TOOLS:
        said = (
            docker(
                "run",
                "--rm",
                "--network",
                "none",
                "--entrypoint",
                tool_path(major, tool),
                image,
                "--version",
            )
            .stdout.decode(errors="replace")
            .strip()
        )
        found = re.match(r"^{} \(PostgreSQL\) (\d+)\.".format(re.escape(tool)), said)
        if not found or int(found.group(1)) != major:
            raise RuntimeError(
                "{} said {!r}, not version {}".format(tool_path(major, tool), said, major)
            )
        # It says its package's version too: ... 18.7 (Debian 18.7-1.pgdg12+5)
        version = re.search(r"\(Debian (\S+)\)$", said)
        if (
            not version
            or "\nVersion: {}\n".format(version.group(1)) not in records.get(package, "")
            or tool_path(major, tool)[1:] not in records[package + ".md5sums"]
        ):
            raise RuntimeError(
                "the image's package records have no {} of {!r}".format(package, said)
            )
        check_libraries(image, major, tool)
        print("ok  {}: {}".format(tool_path(major, tool), said))


def certificate_for(server, folder):
    """A certificate for a server's name: the file it is in, its text, and its key's."""
    certificate = os.path.join(folder, server + ".crt")
    key = os.path.join(folder, server + ".key")
    made = subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2"]
        + ["-subj", "/CN=oneuptime", "-addext", "subjectAltName=DNS:" + server]
        + ["-out", certificate, "-keyout", key],
        capture_output=True,
        timeout=COMMAND_SECONDS,
    )
    if made.returncode != 0:
        raise RuntimeError("openssl: " + made.stderr.decode(errors="replace").strip())
    with open(certificate, encoding="ascii") as public, open(key, encoding="ascii") as private:
        return certificate, public.read(), private.read()


def wait_until_ready(server):
    deadline = time.monotonic() + READY_SECONDS
    while time.monotonic() < deadline:
        # The entrypoint starts a server for its init scripts, then the real one:
        # ready on the socket and over TCP is the real one.
        done = docker(
            "exec", server, "pg_isready", "-U", "postgres", "-h", "127.0.0.1", check=False
        )
        if done.returncode == 0:
            return
        time.sleep(2)
    raise RuntimeError("{} was not ready within {} s".format(server, READY_SECONDS))


def psql(server, database, sql):
    return (
        docker("exec", server, "psql", "-U", "postgres", "-d", database, "-tAc", sql)
        .stdout.decode()
        .strip()
    )


def check_round_trip(image, major, network, folder):
    """pg_dump dumps a database of a server of the major, and pg_restore restores it."""
    server = "oneuptime-pg-tools-check-{}-{}".format(major, secrets.token_hex(4))
    password = secrets.token_hex(16)
    trusted, certificate, key = certificate_for(server, folder)
    docker(
        "run",
        "-d",
        "--name",
        server,
        "--network",
        network,
        "-e",
        "POSTGRES_PASSWORD={}".format(password),
        "-e",
        "CERTIFICATE=" + certificate,
        "-e",
        "KEY=" + key,
        "--entrypoint",
        "sh",
        SERVER_IMAGE.format(major=major),
        "-c",
        # PostgreSQL takes a key only from a file that nobody else can read.
        'cd /tmp && echo "$CERTIFICATE" > server.crt && (umask 077 && echo "$KEY" > server.key) '
        "&& chown postgres server.key && exec docker-entrypoint.sh postgres "
        "-c ssl=on -c ssl_cert_file=/tmp/server.crt -c ssl_key_file=/tmp/server.key",
    )
    try:
        wait_until_ready(server)
        psql(server, "postgres", "CREATE DATABASE source")
        psql(server, "postgres", "CREATE DATABASE target")
        psql(
            server,
            "source",
            "CREATE TABLE backup_check (id integer PRIMARY KEY); "
            "INSERT INTO backup_check SELECT generate_series(1, {})".format(ROWS),
        )
        connect = ["-h", server, "-U", "postgres"]
        client = [
            "--network",
            network,
            "-e",
            "PGPASSWORD={}".format(password),
            "-e",
            "PGSSLMODE=verify-full",
            "-e",
            "PGSSLROOTCERT=/server.crt",
            "-v",
            trusted + ":/server.crt:ro",
        ]
        dump = docker(
            "run",
            "--rm",
            *client,
            "--entrypoint",
            tool_path(major, "pg_dump"),
            image,
            *connect,
            "-d",
            "source",
            "--format=custom",
        ).stdout
        docker(
            "run",
            "-i",
            "--rm",
            *client,
            "--entrypoint",
            tool_path(major, "pg_restore"),
            image,
            *connect,
            "-d",
            "target",
            "--no-owner",
            "--exit-on-error",
            stdin=dump,
        )
        rows = psql(server, "target", "SELECT count(*) FROM backup_check")
        if rows != str(ROWS):
            raise RuntimeError("the restored database holds {} rows, not {}".format(rows, ROWS))
        print(
            "ok  PostgreSQL {}: dumped {} bytes and restored {} rows".format(
                major, len(dump), rows
            )
        )
    except Exception:
        log = docker("logs", server, check=False)
        sys.stderr.write(log.stdout.decode(errors="replace"))
        sys.stderr.write(log.stderr.decode(errors="replace"))
        raise
    finally:
        docker("rm", "-f", server, check=False)


def main(argv):
    if len(argv) != 2:
        sys.stderr.write(__doc__)
        return 2
    image = argv[1]
    network = "oneuptime-pg-tools-check-{}".format(secrets.token_hex(4))
    try:
        docker("network", "create", network)
        try:
            records = package_records(image)
            listed = "".join(text for name, text in records.items() if name.endswith(".md5sums"))
            for library in sorted(BROUGHT):
                if "/{}\n".format(library) not in listed:
                    raise RuntimeError("no package record of the image names " + library)
            with tempfile.TemporaryDirectory() as folder:
                for major in MAJORS:
                    check_versions(image, major, records)
                    check_round_trip(image, major, network, folder)
        finally:
            docker("network", "rm", network, check=False)
    except (RuntimeError, subprocess.TimeoutExpired) as problem:
        sys.stderr.write("FAIL {}\n".format(problem))
        return 1
    print("pg_dump and pg_restore {} run in {}".format(", ".join(map(str, MAJORS)), image))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

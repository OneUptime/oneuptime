#!/usr/bin/env python3
"""The Rust app image's pg_dump and pg_restore 16, 17 and 18 run, and dump and restore.

Admin Dashboard > Settings > Backups dumps a database with the oldest pg_dump at least as
new as its server, and restores it with the pg_restore beside it
(ee/Server/Backup/Postgres/PostgresTools.ts), so the image carries one set per PostgreSQL
major a server may run, in /usr/lib/postgresql/<major>/bin (rust/Dockerfile.app's
postgres-tools stage). For each major, as the image's own user:

  - pg_dump and pg_restore answer --version with that major: each starts, with every
    library it loads in the image;
  - against a PostgreSQL server of that major, in a container of its own, pg_dump dumps a
    database (custom format, over the network, by the server's name) and pg_restore
    restores the dump into another, which then holds the dumped rows.

Usage: check_image_postgres_tools.py IMAGE

Needs Docker and Python 3.8 or later. The servers come from POSTGRES_SERVER_IMAGE
(mirror.gcr.io/library/postgres:<major>-alpine by default, <major> filled in). Every
container and the network it makes are removed afterwards; a server's log is printed when
its check fails.
"""

import os
import re
import secrets
import subprocess
import sys
import time

MAJORS = (16, 17, 18)
TOOLS = ("pg_dump", "pg_restore")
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


def check_versions(image, major):
    """Each tool of the major answers --version with that major."""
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
        print("ok  {}: {}".format(tool_path(major, tool), said))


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


def check_round_trip(image, major, network):
    """pg_dump dumps a database of a server of the major, and pg_restore restores it."""
    server = "oneuptime-pg-tools-check-{}-{}".format(major, secrets.token_hex(4))
    password = secrets.token_hex(16)
    docker(
        "run",
        "-d",
        "--rm",
        "--name",
        server,
        "--network",
        network,
        "-e",
        "POSTGRES_PASSWORD={}".format(password),
        SERVER_IMAGE.format(major=major),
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
        dump = docker(
            "run",
            "--rm",
            "--network",
            network,
            "-e",
            "PGPASSWORD={}".format(password),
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
            "--network",
            network,
            "-e",
            "PGPASSWORD={}".format(password),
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
            for major in MAJORS:
                check_versions(image, major)
                check_round_trip(image, major, network)
        finally:
            docker("network", "rm", network, check=False)
    except (RuntimeError, subprocess.TimeoutExpired) as problem:
        sys.stderr.write("FAIL {}\n".format(problem))
        return 1
    print("pg_dump and pg_restore {} run in {}".format(", ".join(map(str, MAJORS)), image))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

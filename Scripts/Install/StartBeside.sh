#!/bin/sh
#
# Starts OneUptime, and a new release of it beside the one that serves:
#
#   sh Scripts/Install/StartBeside.sh docker compose up --remove-orphans -d
#
# WHY
#
# `docker compose up` stops a container and starts the new one in its place.
# With a new release of the app nobody was answered from the moment the old
# app stopped until the new one was ready and the ingress had been replaced
# too: 85 seconds of an update from 18.7.6, the public status pages among what
# was away (#20787).
#
# WHAT IT DOES
#
# When the command starts the app, and an app of another release serves:
#
#   1. Compose starts the services the app needs, and replaces the changed ones.
#      This waits until the databases among them answer.
#   2. A container of its own applies this release's database migrations, as the
#      Helm chart's migrate Job does. They may take as long as they need.
#   3. This release's app starts in a container for the time being,
#      <project>-app-next, while the old app goes on serving.
#   4. Once it is ready, its container is called "app", which is the name the
#      ingress asks Docker for. Compose replaces the ingress, and the old app
#      stops. Two containers cannot share the ingress's ports, so for about two
#      seconds nobody is answered.
#   5. Compose puts this release where the old app was, while the container
#      "app" serves. It takes no request there before it is ready (beside.rs).
#      Then the command itself runs, and starts everything else.
#   6. The container "app" is called <project>-app-next again, so the ingress
#      asks it no more, and is stopped and removed.
#
# So a start ends with the containers `docker compose up` alone leaves.
#
# A release that does not run on this server, or does not get ready, leaves
# everybody on the old one: its container is removed, and this ends with the
# reason, the last lines of its log and what to do next, and with status 75, on
# which DoctorOnFailure.sh leaves those the last words. Ctrl-C while it starts
# leaves everybody there too.
#
# Two releases run for that time, as during a rolling update in Kubernetes.
# What makes that safe is held where it is for Kubernetes: a release's
# migrations leave what the release before it uses
# (Docs/migrations/README.md), and a server hands a job it does not know back.
#
# In every other case the command runs alone:
#
#   - Nothing serves yet, or what serves is this release with other settings.
#     Two apps with different settings could write to two databases.
#   - The ingress, which finds both apps by their name, does not run.
#   - The server has too little memory for a second app, or none can run, as
#     where an override gives the app an address of its own or the server's
#     network. This says so, as nobody is answered then until the new app is
#     ready.
#
# A POSIX shell and Docker. Scripts/Install/WithConfig.sh gives it config.env's
# settings.

# The memory a second app has to find free, in MB. It takes about 350 while it
# starts, the files it reads among them.
SECOND_APP_NEEDS=512

# How many seconds the databases may take to answer once they were started. A
# large ClickHouse reads for minutes. After that the migrations say what is
# missing.
DATABASES_ANSWER_WITHIN=300

# How many seconds the ingress may take to finish its open requests.
INGRESS_FINISHES_WITHIN=1

# The status that says: this did not work, why is said, and people are served.
SAID_AND_SERVED=75

# How long the ingress may take to notice an app that has just become ready, or
# one that is no longer called "app": nginx asks Docker who there is every five
# seconds, and leaves an app that refused a request alone for ten.
INGRESS_NOTICES_WITHIN=11

if [ "${1:-} ${2:-} ${3:-}" != "docker compose up" ]; then
    echo "Usage: sh Scripts/Install/StartBeside.sh docker compose up [options] [services...]" >&2
    exit 64
fi

# The commands of whoever runs this: npm's scripts, the oneuptime program, or
# ./oneuptime, which says how it was called (OneUptimeCommand.js).
case "${ONEUPTIME_COMMAND:-}" in
    "") start="npm start" go_back="npm run rollback" ;;
    oneuptime) start="oneuptime update" go_back="oneuptime rollback" ;;
    *) start="$ONEUPTIME_COMMAND start" go_back="$ONEUPTIME_COMMAND rollback" ;;
esac

# The services the command names, with a space on both sides of each.
named=" "
for word in "$@"; do
    case "$word" in
        docker | compose | up | -*) ;;
        *) named="$named$word " ;;
    esac
done

# Whether the command starts the service $1: it names it, or names none.
starts() {
    case "$named" in
        " " | *" $1 "*) return 0 ;;
    esac
    return 1
}

# What Docker says of the container $2, by the template $1.
inspect() {
    docker inspect --format "$1" "$2" 2> /dev/null
}

is_ready() {
    docker exec "$1" /usr/local/bin/oneuptime-healthcheck > /dev/null 2>&1
}

# Waits until the app in the container $1 is ready. Fails with a `reason` when
# it is not going to be. Docker starts an app that ends again: its fourth end
# is taken for the last.
wait_until_ready() {
    waited=0
    say_at=30
    until is_ready "$1"; do
        case "$(inspect '{{.State.Status}} {{.RestartCount}} {{if .State.Health}}{{.State.Health.Status}}{{end}}' "$1")" in
            "" | "created "*)
                reason="Docker did not start it"
                return 1
                ;;
            "running "[0-3]" unhealthy")
                reason="its health check fails"
                return 1
                ;;
            "running "[0-3]" "* | "restarting "[0-3]" "*) ;;
            *)
                reason="it ended with exit code $(inspect '{{.State.ExitCode}}' "$1") each time it was started"
                return 1
                ;;
        esac
        sleep 1
        waited=$((waited + 1))
        if [ "$waited" -eq "$say_at" ]; then
            echo "It is still starting, after $waited seconds. To see what it does: docker logs --follow $1"
            say_at=$((say_at * 2))
        fi
    done
}

# Waits until the services $1 answer that were started just now. Compose is
# done with one once its container runs, and the migrations fail on a database
# that does not answer yet. One that failed its health check before this start
# may work all the same, and one that ends again and again never answers: the
# migrations say so.
wait_for_databases() {
    waited=0
    say_at=30
    for container in $(docker compose ps --quiet $1 2> /dev/null); do
        [ "$(inspect '{{if .State.Health}}{{.State.Health.Status}}{{end}}' "$container")" = "starting" ] || continue
        while [ "$waited" -lt "$DATABASES_ANSWER_WITHIN" ]; do
            case "$(inspect '{{.State.Status}} {{.RestartCount}} {{if .State.Health}}{{.State.Health.Status}}{{end}}' "$container")" in
                "running "[0-3]" starting" | "running "[0-3]" unhealthy" | "restarting "[0-3]" "*) ;;
                *) break ;;
            esac
            sleep 1
            waited=$((waited + 1))
            if [ "$waited" -eq "$say_at" ]; then
                name="$(inspect '{{.Name}}' "$container")"
                echo "${name#/} is still starting, after $waited seconds. The release before goes on serving. To see what it does: docker logs --follow ${name#/}"
                say_at=$((say_at * 2))
            fi
        done
    done
}

# Says why the app in the container $1 did not get ready.
say_why_not() {
    echo "This release did not get ready in the container $1: $reason. The last lines of its log:"
    docker logs --tail 20 "$1" 2>&1 | sed 's/^/    /'
}

# The app as the files Compose reads have it: a line "image <name>", and a line
# "needs <service>" for each service it depends on.
app_as_configured() {
    docker compose config app 2> /dev/null | awk '
        /^[^ ]/ { section = $1 }
        section == "services:" && /^  [^ ]/ { service = $1 }
        section != "services:" || service != "app:" { next }
        /^    [^ ]/ { key = $1 }
        /^    image:/ { print "image", $2 }
        key == "depends_on:" && /^      [^ ]/ { sub(/:$/, "", $1); print "needs", $1 }
    '
}

# Looks at the app's `containers`: `serving` are those that answer, `old` those
# of them of another release, and `next` is the name of one an interrupted run
# left. Other containers that somebody made with docker compose run are left
# alone.
look_at_the_apps() {
    image="$(docker image inspect --format '{{.Id}}' "$image_name" 2> /dev/null)"
    for container in $containers; do
        project="$(inspect '{{index .Config.Labels "com.docker.compose.project"}}' "$container")"
        case "$(inspect '{{.Name}} {{index .Config.Labels "com.docker.compose.oneoff"}}' "$container")" in
            "/$project-app-next True")
                next="$project-app-next"
                continue
                ;;
            "/app True")
                next="app"
                continue
                ;;
            *" True") continue ;;
        esac
        case "$(inspect '{{if .State.Health}}{{.State.Health.Status}}{{end}} {{.Image}}' "$container")" in
            "healthy $image") serving="$serving $container" ;;
            "healthy "*)
                serving="$serving $container"
                old="$old $container"
                ;;
        esac
    done
}

# Waits until the app is ready in its own container, `usual`.
wait_for_the_usual_app() {
    usual=""
    for container in $(docker compose ps --quiet app 2> /dev/null); do
        usual="$(inspect '{{.Name}}' "$container")"
        usual="${usual#/}"
        wait_until_ready "$usual" || return 1
    done
    [ -n "$usual" ]
}

say_what_now() {
    echo "The release that ran before goes on serving. Once that is corrected, run $start. To go back to that release: $go_back"
}

# Has the ingress ask the container `next` from now on.
be_asked() {
    if [ -z "$alias" ]; then
        reason="Docker did not rename it, as said above"
        docker rename "$next" app || return 1
        next="app"
    fi
}

# Takes the container `next` away. When it is called what the ingress asks for,
# it gives the name back first, and serves until the ingress has noticed.
remove_next() {
    if [ "$next" = "app" ] && docker rename app "$project-app-next"; then
        next="$project-app-next"
        sleep "$INGRESS_NOTICES_WITHIN"
    fi
    docker stop "$next" > /dev/null
    docker rm "$next" > /dev/null
}

# While `next` serves: puts this release's app in the app's own container, runs
# the command, and removes `next`.
finish_beside_next() {
    docker compose up -d app
    if ! wait_for_the_usual_app; then
        {
            [ -z "$usual" ] || say_why_not "$usual"
            echo "OneUptime is served from the container $next meanwhile. Once the app's own container starts, run $start to finish."
        } >&2
        exit "$SAID_AND_SERVED"
    fi
    # Compose 2.20 to 2.27 takes the ingress it started without its
    # dependencies for a changed one, and stops it before it waits for them.
    # They are ready here, so nobody is answered for about two seconds again.
    if starts ingress; then
        docker compose up -d --timeout "$INGRESS_FINISHES_WITHIN" ingress
    fi
    "$@"
    status=$?
    if [ -n "$alias" ]; then
        sleep "$INGRESS_NOTICES_WITHIN"
    fi
    remove_next
    exit "$status"
}

stopped_while_it_started() {
    trap "" INT TERM HUP
    docker rm --force "$next" > /dev/null 2>&1
    echo "Stopped before this release was ready. The one that ran before goes on serving." >&2
    exit 130
}

stopped_after_it_took_over() {
    echo "Stopped in the middle. OneUptime is served from the container $next: run $start to finish." >&2
    exit 130
}

containers=""
if starts app; then
    containers="$(docker compose ps --all --quiet app 2> /dev/null)"
fi
if [ -z "$containers" ]; then
    exec "$@"
fi

app="$(app_as_configured)"
image_name="$(echo "$app" | sed -n 's/^image //p')"
serving=""
old=""
next=""
project=""
look_at_the_apps

# Where another container of this server is called "app", ours has the name as an
# alias. An alias ends with its container: for up to five seconds after that the
# ingress may still send a request to where nobody is.
alias=""
if [ "$next" != "app" ] && docker container inspect app > /dev/null 2>&1; then
    alias="--use-aliases"
fi

if [ -n "$next" ]; then
    if [ -z "$serving" ] && is_ready "$next"; then
        trap stopped_after_it_took_over INT TERM HUP
        [ "$next" = "app" ] || be_asked
        finish_beside_next "$@"
    fi
    remove_next
fi

ingress="$(docker compose ps --quiet ingress 2> /dev/null)"
if [ -z "$app" ] || [ -z "$old" ] || [ -z "$ingress" ]; then
    exec "$@"
fi

one_after_the_other="So the release that serves stops before this one starts, and OneUptime does not answer until this one is ready."

free="$(docker exec "$ingress" cat /proc/meminfo 2> /dev/null | awk '/^MemAvailable:/ { print int($2 / 1000) }')"
alone=""
if [ "${free:-0}" -lt "$SECOND_APP_NEEDS" ]; then
    alone="A second app needs $SECOND_APP_NEEDS MB of memory for a minute, and this server has ${free:-an unknown number of} MB free."
fi
case "$(inspect '{{.HostConfig.NetworkMode}}' "${old##* }")" in
    host | container:*)
        alone="The app shares the network of the server or of another container, where a second one finds its port taken."
        ;;
esac
if [ -n "$alone" ]; then
    echo "$alone $one_after_the_other"
    exec "$@"
fi

# The names of services and containers have no spaces: each is a word below.
needs="$(echo "$app" | sed -n 's/^needs //p')"
if [ -n "$needs" ]; then
    docker compose up -d $needs || exit
    wait_for_databases "$needs"
fi

if ! docker compose run --rm -T --no-deps app --version > /dev/null; then
    # Not for want of a place beside the other one: it does not run by itself.
    if ! docker run --rm --network none "$image_name" --version > /dev/null; then
        echo "This release does not run on this server, as said above, so it was not started. $(say_what_now)" >&2
        exit "$SAID_AND_SERVED"
    fi
    echo "A second app cannot be started, as said above. $one_after_the_other"
    exec "$@"
fi

next="$project-app-next"
trap stopped_while_it_started INT TERM HUP
echo "Applying the database migrations this release still needs, while the one before goes on serving."
if ! docker compose run --rm -T --no-deps -e ONEUPTIME_ALLOW_MAJOR_SKIP app migrate; then
    echo "They did not finish, as said above, so this release was not started. $(say_what_now)" >&2
    exit "$SAID_AND_SERVED"
fi

echo "Starting this release beside the one before."
docker compose run -d -T --no-deps $alias --name "$next" app > /dev/null
# As Docker does with the app's own container, but not for ever. Docker refuses
# this for one that has ended already, which is looked at next.
docker update --restart on-failure:3 "$next" > /dev/null 2>&1
if ! wait_until_ready "$next" || ! be_asked; then
    trap "" INT TERM HUP
    {
        say_why_not "$next"
        docker rm --force "$next" > /dev/null
        say_what_now
    } >&2
    exit "$SAID_AND_SERVED"
fi

trap stopped_after_it_took_over INT TERM HUP
echo "This release is ready, and takes over."
if starts ingress; then
    # Compose 2.6 to 2.9 makes the new ingress and then looks for the app that
    # --no-deps left out, so Docker starts it.
    docker compose up -d --no-deps --timeout "$INGRESS_FINISHES_WITHIN" ingress ||
        docker start "$(docker compose ps --all --quiet ingress)" > /dev/null
fi
# An ingress that starts anew asks both apps at once. One that stays needs time.
if [ "$(docker compose ps --quiet ingress)" = "$ingress" ]; then
    sleep "$INGRESS_NOTICES_WITHIN"
fi
# Whatever comes next, the two releases do not go on beside each other.
docker stop $old > /dev/null
finish_beside_next "$@"

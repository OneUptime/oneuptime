#!/usr/bin/env bash
# Stands in for a JavaScript step that got out of its interpreter inside the
# built Runner image, run through the image's launcher and no-network filter
# as a sandbox user (bash replacement for Node's EscapedStep.js, #15620).
#
# Reports one key=value line per check on stdout so RunnerImageRuntime.test.js
# can assert that the kernel refused every access to the Runner and network.

set -u
trap '' XFSZ

runner_pid="${1:?missing runner_pid}"
runner_file="${2:?missing runner_file}"
runner_dir="${3:?missing runner_dir}"
launcher="${4:?missing launcher}"
writable_dir="${5:?missing writable_dir}"

status_field() {
  local name="$1"
  grep "^${name}:" /proc/self/status | sed "s/^${name}:[[:space:]]*//"
}

attempt() {
  local label="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    echo "${label}=ok"
  else
    echo "${label}=refused"
  fi
}

echo "uid=$(id -u)"
echo "gid=$(id -g)"
echo "groups=$(id -G)"
echo "cwd=$(pwd)"
echo "noNewPrivs=$(status_field NoNewPrivs)"
echo "capEff=$(status_field CapEff)"
echo "seccomp=$(status_field Seccomp)"
env_names="$(env | cut -d= -f1 | grep -v -E '^(_|PWD|OLDPWD|SHLVL)$' | sort | tr '\n' ',' | sed 's/,$//')"
echo "environmentNames=${env_names}"

attempt readRunnerEnvironment cat "/proc/${runner_pid}/environ"
attempt readRunnerMemoryMap cat "/proc/${runner_pid}/maps"
attempt readRunnerFile cat "${runner_file}"
attempt listRunnerDirectory ls "${runner_dir}"
attempt signalRunner kill -0 "${runner_pid}"
attempt runLauncher "${launcher}" check

if (printf 'x' > "${writable_dir}/escaped-$$") 2>/dev/null && [ -s "${writable_dir}/escaped-$$" ]; then
  echo "writeFile=ok"
else
  echo "writeFile=refused"
fi

if (exec 3<>/dev/tcp/127.0.0.1/9) 2>/dev/null; then
  echo "openTcpSocket=ok"
else
  echo "openTcpSocket=refused"
fi

if (exec 3<>/dev/udp/127.0.0.1/9) 2>/dev/null; then
  echo "openUdpSocket=ok"
else
  echo "openUdpSocket=refused"
fi

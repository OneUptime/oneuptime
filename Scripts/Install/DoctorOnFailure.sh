#!/bin/sh
#
# Runs a step of `npm start`, and the doctor when the step fails, then exits
# with the step's own status:
#
#   sh ./Scripts/Install/DoctorOnFailure.sh npm run status-check
#
# WHY
#
# npm start chains its steps with &&, and the doctor ran only at the end
# (Doctor.js --after-start), so only when every step before it had worked:
# only when OneUptime was already up. A start that failed - Compose's
# "dependency failed to start: container ... is unhealthy", or the status
# check's "Maximum retries reached" after five minutes - ended with that
# message, and the person had to know npm run doctor exists to learn which
# service failed and why (#12806).
#
# `docker compose up` and the status check run through this script now.
# When one of them fails, the doctor checks everything and prints what is
# wrong, worst first, with the last lines of each failing service's log and
# the fix (Doctor.js --after-failure).
#
# The step's status is kept, whatever the doctor finds and however it ends,
# so a failed start still fails the scripts and CI that run it. A step that
# Ctrl-C or another signal stopped gets no doctor: the person stopped it. Nor
# does one that ends with 75: it has said why it failed and what to do, while
# OneUptime goes on answering (StartBeside.sh), and that is to be the last word.
#
# A POSIX shell and Node.js, which npm start needs anyway.

if [ "$#" -eq 0 ]; then
    echo "Usage: sh Scripts/Install/DoctorOnFailure.sh <command> [arguments...]" >&2
    exit 64
fi

# Ctrl-C reaches the step too; this only notes it, so no doctor follows.
_dof_interrupted=""
trap '_dof_interrupted=yes' INT

"$@"
_dof_status=$?

trap - INT

# Above 128, a signal stopped the step.
if [ "$_dof_status" -ne 0 ] && [ "$_dof_status" -ne 75 ] && [ "$_dof_status" -le 128 ] && [ -z "$_dof_interrupted" ]; then
    echo ""
    node "$(dirname "$0")/Doctor.js" --after-failure
fi

exit "$_dof_status"

#!/usr/bin/env bash
#
# Reads the OneUptime blog's git history for the Home image, once, as the
# image is built, so that a Home server starts with it rather than reading it
# itself (#12142).
#
#   bash ReadBlogHistory.sh <blog> <destination> [<history to start from>]
#
# Home shows each post's contributors and the day its README last changed,
# from the blog's history (Utils/BlogPost.ts, Utils/BlogPostHistory.ts). One
# `git log` over the whole history took 9 to 10 minutes of a core in December
# 2026 (63,000 commits), and every Home server ran it when it started. Now the
# image carries what git log printed, and a server reads that in about a
# second and then only the commits each pull brings
# (Utils/ShippedBlogHistory.ts).
#
# The destination, which must not be there yet, gets three files:
#
#   commit   the commit the history is read to: the blog's HEAD
#   format   the arguments git log is given, one to a line: Home's own
#            (CodeRepositoryUtil.getCommitAuthorsWithFiles over the posts),
#            and Home uses the history only while they still are
#   log.gz   what git log printed, gzipped
#
# A history to start from is one this script wrote for an earlier commit of
# the blog: the release build mounts the previous release's image, which has
# one. When the blog's HEAD descends from its commit and it was read with the
# same arguments, only the commits after that are read, and its log follows
# theirs - what a Home server that had read the history to that commit would
# read after a pull. Otherwise, or with none, the whole history is read: in
# BLOG_HISTORY_JOBS parts at once (as many as there are processors, up to 8),
# each the commits between two commits of the first-parent chain, cut into
# even lengths, newest part first. git log takes about as long for each
# commit, and the parts together list every commit once, as one read would.
# Home's history does not depend on the order they come in
# (Utils/BlogPostHistory.ts), and over the blog's history of December 2026
# the parts, joined, were what one read prints, byte for byte: eight at once
# read it in 96 s, where one read took 527.
#
# Any failure fails the image build, and leaves nothing at the destination.
# Tests/Ops/HomeBlogHistory.test.js runs it.

set -euo pipefail

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ] || [ -z "$1" ] || [ -z "$2" ]; then
	echo "Usage: ReadBlogHistory.sh <blog> <destination> [<history to start from>]" >&2
	exit 2
fi

BLOG="$1"
DESTINATION="$2"
SEED="${3:-}"

# What Home gives git log (CodeRepositoryUtil.COMMIT_AUTHORS_WITH_FILES_LOG_ARGUMENTS),
# and the posts it reads.
ARGUMENTS=(log --no-merges '--pretty=format:%x1e%an%x1f%ae%x1f%cI' --name-only)
PATHSPEC=(-- posts)
FORMAT="$(printf '%s\n' "${ARGUMENTS[@]}" "${PATHSPEC[@]}")"

JOBS="${BLOG_HISTORY_JOBS:-}"
if [ -z "$JOBS" ]; then
	JOBS="$(nproc 2>/dev/null || echo 1)"
	if [ "$JOBS" -gt 8 ]; then
		JOBS=8
	fi
fi
case "$JOBS" in
'' | *[!0-9]* | 0)
	echo "ReadBlogHistory: BLOG_HISTORY_JOBS must be a whole number of at least 1, not '${JOBS}'." >&2
	exit 2
	;;
esac

if [ -e "$DESTINATION" ]; then
	echo "ReadBlogHistory: ${DESTINATION} already exists; not writing into it." >&2
	exit 1
fi

HEAD="$(git -C "$BLOG" rev-parse --verify --quiet 'HEAD^{commit}' 2>/dev/null)" || {
	echo "ReadBlogHistory: ${BLOG} is not a git checkout with a commit." >&2
	exit 1
}

PARENT="$(dirname "$DESTINATION")"
mkdir -p "$PARENT"
WORK="$(mktemp -d "${PARENT}/.blog-history.XXXXXX")"
cleanup() {
	local running
	running="$(jobs -p)"
	if [ -n "$running" ]; then
		# shellcheck disable=SC2086
		kill $running 2>/dev/null || true
		wait 2>/dev/null || true
	fi
	rm -rf "$WORK"
}
trap cleanup EXIT

started="$(date +%s)"

# Prints the logs in the files given, in order, as one git log would have
# printed them: git ends each commit's list of files with a newline and puts
# an empty line between two commits, so an empty line goes between two logs
# that list any, and nothing after the last.
join_logs() {
	local log printed=0
	for log in "$@"; do
		if [ -s "$log" ]; then
			if [ "$printed" -eq 1 ]; then
				printf '\n'
			fi
			cat "$log"
			printed=1
		fi
	done
}

# The commit of the history to start from, when it fits; and why not, when not.
from=""
reason=""
if [ -z "$SEED" ]; then
	reason="none given"
elif [ ! -f "$SEED/commit" ] || [ ! -f "$SEED/format" ] || [ ! -f "$SEED/log.gz" ]; then
	reason="none at ${SEED}"
else
	seed_commit="$(cat "$SEED/commit")"
	if ! [[ "$seed_commit" =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]]; then
		reason="${SEED}/commit is not a commit hash"
	elif [ "$(cat "$SEED/format")" != "$FORMAT" ]; then
		reason="it was read with other arguments"
	elif ! git -C "$BLOG" merge-base --is-ancestor "$seed_commit" "$HEAD" 2>/dev/null; then
		reason="the blog's HEAD does not descend from its commit, ${seed_commit}"
	elif ! gzip -dc "$SEED/log.gz" >"$WORK/seed.log" 2>/dev/null; then
		reason="its log.gz is not whole"
	else
		from="$seed_commit"
	fi
fi

if [ -n "$from" ]; then
	echo "ReadBlogHistory: reading the commits after ${from}, from the history read to it"
	git -C "$BLOG" "${ARGUMENTS[@]}" "${from}..${HEAD}" "${PATHSPEC[@]}" >"$WORK/new.log"
	join_logs "$WORK/new.log" "$WORK/seed.log" | gzip -9 >"$WORK/log.gz"
	rm "$WORK/new.log" "$WORK/seed.log"
else
	rm -f "$WORK/seed.log"
	chain="$(git -C "$BLOG" rev-list --count --first-parent "$HEAD")"
	# Parts of `length` commits of the chain, the last one shorter: as many
	# as JOBS, or fewer where JOBS parts would leave one with nothing in it.
	length=$(((chain + JOBS - 1) / JOBS))
	parts=$(((chain + length - 1) / length))
	echo "ReadBlogHistory: reading the whole history (no history to start from: ${reason}), ${chain} commits along its first parents, in ${parts} parts at once"

	# Part 0 ends at HEAD; part k ends where part k - 1 begins.
	ends=("$HEAD")
	for ((k = 1; k < parts; k++)); do
		ends+=("$(git -C "$BLOG" rev-parse --verify "${HEAD}~$((k * length))")")
	done
	pids=()
	logs=()
	for ((k = 0; k < parts; k++)); do
		if [ "$k" -lt $((parts - 1)) ]; then
			range="${ends[k + 1]}..${ends[k]}"
		else
			range="${ends[k]}"
		fi
		git -C "$BLOG" "${ARGUMENTS[@]}" "$range" "${PATHSPEC[@]}" >"$WORK/part.$k" &
		pids+=("$!")
		logs+=("$WORK/part.$k")
	done
	for pid in "${pids[@]}"; do
		wait "$pid"
	done
	join_logs "${logs[@]}" | gzip -9 >"$WORK/log.gz"
	rm "${logs[@]}"
fi

printf '%s\n' "$HEAD" >"$WORK/commit"
printf '%s\n' "$FORMAT" >"$WORK/format"
chmod 755 "$WORK"
mv "$WORK" "$DESTINATION"
trap - EXIT

echo "ReadBlogHistory: wrote ${DESTINATION}, the history to ${HEAD}: $(wc -c <"$DESTINATION/log.gz") bytes gzipped, in $(($(date +%s) - started)) s"

#!/usr/bin/env bash
#
# Clones the OneUptime blog for the Home image, with its whole history: the
# Home server reads that history for each post's contributors and updated
# date (Utils/BlogPost.ts, Utils/BlogPostUpdatedDate.ts), so the clone is
# never shallow.
#
#   bash CloneBlog.sh /usr/src/blog
#
# The blog is ~4 GB, nearly all of it its posts' images. GitHub counts its
# ~780,000 objects for ~20 seconds and then sends them at 3-5 MiB/s, so a
# clone takes 15-20 minutes, in one transfer that git cannot resume. Nothing
# gave up a transfer that stopped delivering: the Home image build of release
# 14.0.103's gate (Build run 41681440927, 2026-11-03) sat at "Cloning into
# 'blog'..." until its 45-minute timeout, with nothing in the log to tell a
# stalled transfer from a slow one. So:
#
#   - a transfer slower than BLOG_CLONE_LOW_SPEED_LIMIT bytes a second
#     (100 KiB) for BLOG_CLONE_LOW_SPEED_TIME seconds (120) is given up, with
#     git's http.lowSpeedLimit and http.lowSpeedTime. Two minutes is six times
#     GitHub's counting, and 100 KiB/s a thirtieth of its usual rate, so only
#     a transfer that has all but stopped is given up;
#   - what the failed attempt left is removed, and the clone starts again, up
#     to BLOG_CLONE_ATTEMPTS times (3), BLOG_CLONE_RETRY_DELAY seconds (15)
#     apart;
#   - --progress logs the transfer's size and rate as it goes.
#
# BLOG_REPOSITORY_URL (https://github.com/oneuptime/blog) is what to clone.
# BLOG_SEED_DIR, when set to an existing full (non-shallow) git clone of the
# blog (for example mounted from the previous release's Home image in CI),
# seeds the destination locally and fetches only the new commits instead of
# re-downloading ~4 GB from GitHub. Any problem with the seed (missing,
# shallow, corrupt, or failed fetch) falls back to a fresh full clone.
# Tests/Ops/HomeBlogClone.test.js sets BLOG_REPOSITORY_URL, BLOG_SEED_DIR and
# the timings to exercise stalls and seeded updates.

set -euo pipefail

if [ "$#" -ne 1 ] || [ -z "$1" ]; then
	echo "Usage: CloneBlog.sh <directory>" >&2
	exit 2
fi

DESTINATION="$1"
URL="${BLOG_REPOSITORY_URL:-https://github.com/oneuptime/blog}"
SEED_DIR="${BLOG_SEED_DIR:-}"
ATTEMPTS="${BLOG_CLONE_ATTEMPTS:-3}"
LOW_SPEED_LIMIT="${BLOG_CLONE_LOW_SPEED_LIMIT:-102400}"
LOW_SPEED_TIME="${BLOG_CLONE_LOW_SPEED_TIME:-120}"
RETRY_DELAY="${BLOG_CLONE_RETRY_DELAY:-15}"

# Each setting is a whole number, and there is at least one attempt and a
# low speed check that can fire (git turns the check off at 0).
for setting in ATTEMPTS LOW_SPEED_LIMIT LOW_SPEED_TIME RETRY_DELAY; do
	case "${!setting}" in
	'' | *[!0-9]*)
		echo "CloneBlog: BLOG_CLONE_${setting} must be a whole number, not '${!setting}'." >&2
		exit 2
		;;
	esac
done
for setting in ATTEMPTS LOW_SPEED_LIMIT LOW_SPEED_TIME; do
	if [ "${!setting}" -lt 1 ]; then
		echo "CloneBlog: BLOG_CLONE_${setting} must be at least 1." >&2
		exit 2
	fi
done

if ! command -v git >/dev/null 2>&1; then
	echo "CloneBlog: git is not installed." >&2
	exit 1
fi

# A failed attempt's directory is removed, so never clone into one that was
# there before: it is not this script's to remove.
if [ -e "$DESTINATION" ]; then
	echo "CloneBlog: ${DESTINATION} already exists; not cloning into it." >&2
	exit 1
fi

# Seed from an existing full clone when available, then incrementally fetch
# every branch and tag from origin so the result is a clean, full-history
# checkout identical to a fresh clone. Returns 0 on success; returns 1 (with
# DESTINATION cleaned up) so the caller falls back to a full clone.
try_seed_and_fetch() {
	local seed="$1"

	if [ -z "$seed" ] || [ ! -d "${seed}/.git" ]; then
		return 1
	fi

	if ! git -c safe.directory='*' -C "$seed" rev-parse --verify HEAD >/dev/null 2>&1; then
		echo "CloneBlog: seed at ${seed} has no valid HEAD; falling back to full clone." >&2
		return 1
	fi

	if [ "$(git -c safe.directory='*' -C "$seed" rev-parse --is-shallow-repository 2>/dev/null || echo true)" != "false" ]; then
		echo "CloneBlog: seed at ${seed} is shallow; falling back to full clone." >&2
		return 1
	fi

	echo "CloneBlog: seeding ${DESTINATION} from ${seed}"
	if ! cp -R "$seed" "$DESTINATION"; then
		rm -rf -- "$DESTINATION"
		echo "CloneBlog: failed to copy seed from ${seed}; falling back to full clone." >&2
		return 1
	fi
	chmod -R u+w "$DESTINATION" 2>/dev/null || true

	if ! git -C "$DESTINATION" remote set-url origin "$URL"; then
		rm -rf -- "$DESTINATION"
		return 1
	fi

	local seed_attempt=1
	while true; do
		echo "CloneBlog: fetching updates from ${URL} into seeded ${DESTINATION} (attempt ${seed_attempt} of ${ATTEMPTS})"
		if git -C "$DESTINATION" \
			-c http.lowSpeedLimit="$LOW_SPEED_LIMIT" \
			-c http.lowSpeedTime="$LOW_SPEED_TIME" \
			fetch --prune --tags --progress origin; then
			local default_branch=""
			default_branch="$(git -C "$DESTINATION" \
				-c http.lowSpeedLimit="$LOW_SPEED_LIMIT" \
				-c http.lowSpeedTime="$LOW_SPEED_TIME" \
				ls-remote --symref origin HEAD 2>/dev/null \
				| sed -n 's|^ref: refs/heads/\([^[:space:]]*\)[[:space:]]*HEAD$|\1|p' \
				| head -n 1 || true)"
			if [ -z "$default_branch" ]; then
				default_branch="$(git -C "$DESTINATION" symbolic-ref --short refs/remotes/origin/HEAD 2>/dev/null | sed 's|^origin/||' || true)"
			fi
			if [ -z "$default_branch" ]; then
				default_branch="$(git -C "$DESTINATION" symbolic-ref --short HEAD 2>/dev/null || true)"
			fi
			if [ -n "$default_branch" ] \
				&& git -C "$DESTINATION" rev-parse --verify "refs/remotes/origin/${default_branch}" >/dev/null 2>&1 \
				&& git -C "$DESTINATION" checkout -B "$default_branch" "refs/remotes/origin/${default_branch}" >/dev/null 2>&1 \
				&& git -C "$DESTINATION" reset --hard "refs/remotes/origin/${default_branch}" >/dev/null 2>&1 \
				&& git -C "$DESTINATION" clean -fdx >/dev/null 2>&1 \
				&& [ "$(git -C "$DESTINATION" rev-parse --is-shallow-repository 2>/dev/null || echo true)" = "false" ]; then
				echo "CloneBlog: updated seeded blog from ${URL} on attempt ${seed_attempt}"
				return 0
			fi
			echo "CloneBlog: could not check out remote HEAD in seeded ${DESTINATION}; falling back to full clone." >&2
			rm -rf -- "$DESTINATION"
			return 1
		fi

		if [ "$seed_attempt" -ge "$ATTEMPTS" ]; then
			echo "CloneBlog: seeded fetch from ${URL} failed after ${seed_attempt} attempts; falling back to full clone." >&2
			rm -rf -- "$DESTINATION"
			return 1
		fi

		echo "CloneBlog: seeded fetch attempt ${seed_attempt} failed; trying again in ${RETRY_DELAY}s." >&2
		sleep "$RETRY_DELAY"
		seed_attempt=$((seed_attempt + 1))
	done
}

if [ -n "$SEED_DIR" ] && try_seed_and_fetch "$SEED_DIR"; then
	exit 0
fi

attempt=1
while true; do
	echo "CloneBlog: cloning ${URL} into ${DESTINATION} (attempt ${attempt} of ${ATTEMPTS})"
	if git \
		-c http.lowSpeedLimit="$LOW_SPEED_LIMIT" \
		-c http.lowSpeedTime="$LOW_SPEED_TIME" \
		clone --progress "$URL" "$DESTINATION"; then
		echo "CloneBlog: cloned ${URL} on attempt ${attempt}"
		exit 0
	fi

	# What the attempt left: git removes a clone that fails, unless it was
	# killed outright.
	rm -rf -- "$DESTINATION"

	if [ "$attempt" -ge "$ATTEMPTS" ]; then
		echo "CloneBlog: could not clone ${URL}: attempt ${attempt} of ${ATTEMPTS} failed." >&2
		exit 1
	fi

	echo "CloneBlog: attempt ${attempt} failed; trying again in ${RETRY_DELAY}s." >&2
	sleep "$RETRY_DELAY"
	attempt=$((attempt + 1))
done

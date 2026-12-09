{{/*
The release version an image reference names, "18.4.0", or "" when its tag
names none ("release", a digest, no tag): "18.4.0", "v18.4.0" and
"enterprise-18.4.0" are 18.4.0, as oneuptime.imageVersion reads them.
Usage: {{- $version := include "oneuptime.imageReleaseVersion" "oneuptime/app:18.4.0" }}
*/}}
{{- define "oneuptime.imageReleaseVersion" -}}
{{- $tag := (include "oneuptime.imageVersion" (toString .) | fromJson).tag -}}
{{- regexFind `^[0-9]+\.[0-9]+\.[0-9]+$` (regexReplaceAll `^[vV]` (trimPrefix "enterprise-" (toString $tag)) "") -}}
{{- end -}}

{{/*
The breaking changes between the release this upgrade replaces and the one it
brings (#12885), for NOTES.txt: each release's, newest first, with the title
its notes give it, which says what to do. Breaking changes ship in minor
releases as well as major ones (RELEASING.md), so they are listed for any
upgrade, not only one that crosses a major.

They come from files/breaking-changes.json, which every chart ships: the
breaking changes of every release up to its own, as their notes list them
(Scripts/Install/BreakingChanges.js says how it is kept). So the list needs
no route to GitHub.

The release that runs is read from the image of the app Deployment, as
templates/major-version-guard.yaml reads it; the one this upgrade brings is
the version the app image's tag names, or the newest the list knows when the
tag names none ("release"). Nothing on a new install, under helm template
(where lookup finds nothing), for a running image whose tag names no
version, or when no release in between lists a breaking change.

Returns the lines to print, or "".
Usage: {{- $notes := include "oneuptime.breakingChangesNotes" . }}
*/}}
{{- define "oneuptime.breakingChangesNotes" -}}
{{- if .Release.IsUpgrade -}}
{{- $deploymentName := printf "%s-app" .Release.Name -}}
{{- $deployment := lookup "apps/v1" "Deployment" .Release.Namespace $deploymentName -}}
{{- if $deployment -}}
{{- $liveImage := "" -}}
{{- range (dig "spec" "template" "spec" "containers" (list) $deployment) -}}
{{- if eq (toString (get . "name")) $deploymentName -}}
{{- $liveImage = toString (get . "image") -}}
{{- end -}}
{{- end -}}
{{- $ledger := .Files.Get "files/breaking-changes.json" | fromJson -}}
{{- $from := include "oneuptime.imageReleaseVersion" $liveImage -}}
{{- $to := include "oneuptime.imageReleaseVersion" (include "oneuptime.image" (dict "Values" .Values "ServiceName" "app")) -}}
{{- if not $to -}}
{{- $to = regexFind `^[0-9]+\.[0-9]+\.[0-9]+$` (toString (get $ledger "through")) -}}
{{- end -}}
{{- if and $from $to (semverCompare (printf ">%s" $from) $to) -}}
{{- $count := 0 -}}
{{- $lines := list -}}
{{- range $release := (get $ledger "releases" | default (list)) -}}
{{- $version := toString (get $release "version") -}}
{{- if and (regexMatch `^[0-9]+\.[0-9]+\.[0-9]+$` $version) (semverCompare (printf ">%s" $from) $version) (semverCompare (printf "<=%s" $to) $version) -}}
{{- $lines = append $lines (printf "  %s" $version) -}}
{{- range $change := (get $release "breakingChanges" | default (list)) -}}
{{- $lines = append $lines (printf "    - %s" (toString $change)) -}}
{{- $count = add1 $count -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if gt $count 0 -}}
BREAKING CHANGES between OneUptime {{ $from }}, which this release ran, and {{ $to }}: {{ $count }}. Each title says what to do; each release's notes say more (https://github.com/OneUptime/oneuptime/releases).

{{ join "\n" $lines }}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

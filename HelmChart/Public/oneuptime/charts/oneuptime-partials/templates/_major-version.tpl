{{/*
The version tag of an image reference and its major version, read as
Scripts/Install/Update.js and the migrate Job
(packages/Common/Server/Utils/Database/MigratedVersion.ts) read versions:
"18.3.0", "v18.3.0" and "enterprise-18.3.0" are major 18. A tag that names
no version ("release", "enterprise-release"), a reference by digest alone and
one without a tag have none: major 0. For templates/major-version-guard.yaml
(#12864).

Returns JSON:
  tag    string  the tag, "" when there is none
  major  int     its major version, 0 when it names none
Usage: {{- $version := include "oneuptime.imageVersion" "docker.io/oneuptime/app:18.3.0" | fromJson }}
*/}}
{{- define "oneuptime.imageVersion" -}}
{{- /* The last path segment, without a digest: a registry's port is no tag. */ -}}
{{- $name := last (splitList "/" (first (splitList "@" (toString .)))) -}}
{{- $tag := "" -}}
{{- if contains ":" $name -}}
{{- $tag = last (splitList ":" $name) -}}
{{- end -}}
{{- $version := regexFind `^[0-9]+\.[0-9]+(\.[0-9]+)?` (regexReplaceAll `^[vV]` (trimPrefix "enterprise-" $tag) "") -}}
{{- $major := 0 -}}
{{- if $version -}}
{{- $major = int (first (splitList "." $version)) -}}
{{- end -}}
{{- dict "tag" $tag "major" $major | toJson -}}
{{- end -}}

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

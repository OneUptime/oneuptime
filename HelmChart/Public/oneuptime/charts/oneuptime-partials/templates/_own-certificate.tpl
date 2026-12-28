{{/*
=============================================================================
Your own certificate for host (#12971): ssl.certificate.existingSecret, a
kubernetes.io/tls Secret of yours in the release's namespace, with the
certificate, followed by its chain, as tls.crt and its private key as
tls.key - from your certificate authority, a wildcard, or one you bought.

The gateway mounts the whole Secret at MOUNT_PATH - never by subPath, so the
kubelet updates its files when the Secret changes - and SSL_CERTIFICATE_FILE
and SSL_CERTIFICATE_KEY_FILE name them. It serves host over HTTPS with them
on nginx.ports.https, as it serves the certificate Let's Encrypt issues with
ssl.provision, and reads them again every minute
(packages/Nginx/HostCertificate.js): new contents of the Secret are served
within a minute or two, with no restart. Every pod that runs OneUptime is
told SSL_CERTIFICATE_FILE: the app then orders no certificate for host from
Let's Encrypt, and OneUptime Health says where yours is renewed. And
httpProtocol is https (oneuptime.httpProtocol), as it is with tls
letsEncrypt.

The volume is optional, as ssl.trustedCaBundle's is: a Secret that is not
there leaves the gateway up, serving host with a temporary certificate and
saying why in its log, rather than keep every visitor out until it is made.

  - oneuptime.ownCertificate.secret: the Secret's name, or nothing.
  - oneuptime.ownCertificate.problem: what is wrong with it beside the values
    that have to agree with it, as the sentence the chart fails with, or
    nothing. Values only, no lookup, so it says the same under helm template.
  - oneuptime.ownCertificate.notes: what the notes say of the Secret itself,
    read with lookup against a live cluster: not there, without tls.crt or
    tls.key, or with no certificate or key in PEM form, or a key with a
    passphrase. Whether the key is the certificate's, and whether the
    certificate covers host, a template cannot read: the gateway checks it,
    says it in its log, and diagnose.sh reports it.

tests/own-certificate_test.yaml holds them to it.
=============================================================================
*/}}

{{- define "oneuptime.ownCertificate.mountPath" -}}/etc/oneuptime/host-certificate{{- end -}}

{{- define "oneuptime.ownCertificate.secret" -}}
{{- $certificate := dict -}}
{{- if kindIs "map" .Values.ssl -}}
{{- $certificate = .Values.ssl.certificate | default dict -}}
{{- end -}}
{{- if kindIs "map" $certificate -}}
{{- trim (toString ($certificate.existingSecret | default "")) -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.ownCertificate.problem" -}}
{{- $secret := include "oneuptime.ownCertificate.secret" . -}}
{{- if $secret -}}
{{- $tls := include "oneuptime.tls" . -}}
{{- $provision := and (kindIs "map" .Values.ssl) .Values.ssl.provision -}}
{{- $service := (.Values.nginx).service | default dict -}}
{{- $type := toString ($service.type | default "") | default (include "oneuptime.exposure.serviceType" .) -}}
{{- $gatewayExternal := or (has $type (list "LoadBalancer" "NodePort")) (not (empty $service.externalIPs)) -}}
{{- $fronted := eq (include "oneuptime.edge.fronted" .) "true" -}}
{{- if not (.Values.nginx).enabled -}}
{{- printf "ssl.certificate.existingSecret names %s, a certificate for the chart's gateway to serve host with, and nginx.enabled is false, so the chart runs no gateway. Give the certificate to what ends TLS in front of OneUptime instead, and remove ssl.certificate.existingSecret." $secret -}}
{{- else if eq $tls "letsEncrypt" -}}
{{- print "ssl.certificate.existingSecret has the chart's gateway serve host with your own certificate, and tls is letsEncrypt, which has it get one from Let's Encrypt. Choose one: remove tls from your values to serve yours, or remove ssl.certificate.existingSecret to have Let's Encrypt's." -}}
{{- else if eq $tls "external" -}}
{{- print "ssl.certificate.existingSecret has the chart's gateway serve host with your own certificate, but tls is external: TLS ends in front of OneUptime, so nobody reaches the gateway's. Give the certificate to your ingress controller, Gateway or load balancer, and remove ssl.certificate.existingSecret; or remove tls from your values to end TLS at the gateway." -}}
{{- else if eq $tls "none" -}}
{{- print "ssl.certificate.existingSecret has the chart's gateway serve host over HTTPS with your own certificate, but tls is none, which is plain HTTP. Remove tls from your values: the chart then sets httpProtocol https." -}}
{{- else if $provision -}}
{{- print "ssl.certificate.existingSecret has the chart's gateway serve host with your own certificate, and ssl.provision is true, which has it get one from Let's Encrypt too. Choose one: set ssl.provision: false to serve yours, or remove ssl.certificate.existingSecret to have Let's Encrypt's. Free certificates for custom domains need neither: letsEncrypt.enabled turns them on." -}}
{{- else if and $fronted (not $gatewayExternal) -}}
{{- printf "ssl.certificate.existingSecret has the chart's gateway serve host with your own certificate on %s-nginx, but people come in through %s, and that Service is internal (ClusterIP), so nobody reaches the certificate. Give the certificate to %s instead, and remove ssl.certificate.existingSecret. Or set exposure: loadBalancer to bring people in at the gateway itself." .Release.Name (ternary "your ingress controller" "your Gateway" (eq (include "oneuptime.ingress.rendered" .) "true")) (ternary "your ingress controller (the Ingress's tls)" "your Gateway's HTTPS listener" (eq (include "oneuptime.ingress.rendered" .) "true")) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Refuses what oneuptime.ownCertificate.problem names, and renders nothing:
oneuptime.validateExposure calls it, in every pod that runs OneUptime and in
the notes.
*/}}
{{- define "oneuptime.validateOwnCertificate" -}}
{{- with include "oneuptime.ownCertificate.problem" . -}}
{{- fail . -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.ownCertificate.notes" -}}
{{- $name := include "oneuptime.ownCertificate.secret" . -}}
{{- if and $name (include "oneuptime.databaseMove.liveCluster" .) -}}
{{- $secret := lookup "v1" "Secret" .Release.Namespace $name | default dict -}}
{{- $data := $secret.data | default dict -}}
{{- $create := printf "kubectl create secret tls %s --cert=cert.pem --key=key.pem --namespace=%s --dry-run=client -o yaml | kubectl apply -f -" $name .Release.Namespace -}}
{{- if not $secret -}}
ssl.certificate.existingSecret names the Secret {{ $name }}, which is not in the
namespace {{ .Release.Namespace }}, so the gateway serves host with a temporary
certificate, which browsers refuse. Make it from your certificate, followed by
its chain, and its private key, and the gateway serves it within a minute or two:

{{ $create }}
{{- else if not (and (hasKey $data "tls.crt") (hasKey $data "tls.key")) -}}
The Secret {{ $name }} (ssl.certificate.existingSecret) has no
{{ ternary "tls.key" "tls.crt" (hasKey $data "tls.crt") }}, so the gateway serves host with a temporary certificate,
which browsers refuse. Put your certificate, followed by its chain, in it as
tls.crt and its private key as tls.key, and the gateway serves them within a
minute or two:

{{ $create }}
{{- else -}}
{{- $certificate := b64dec (index $data "tls.crt") -}}
{{- $key := b64dec (index $data "tls.key") -}}
{{- if not (contains "-----BEGIN CERTIFICATE-----" $certificate) -}}
The tls.crt of the Secret {{ $name }} (ssl.certificate.existingSecret) holds no
certificate in PEM form (-----BEGIN CERTIFICATE-----), so the gateway serves
host with a temporary certificate, which browsers refuse. Convert one in DER
form with openssl x509 -inform der -in cert.der -out cert.pem, then:

{{ $create }}
{{- else if or (contains "-----BEGIN ENCRYPTED PRIVATE KEY-----" $key) (contains "Proc-Type: 4,ENCRYPTED" $key) -}}
The tls.key of the Secret {{ $name }} (ssl.certificate.existingSecret) needs a
passphrase, which nginx cannot type, so the gateway serves host with a
temporary certificate, which browsers refuse. Write the key without it
(openssl pkey -in key.pem -out key-without-passphrase.pem), then:

{{ $create }}
{{- else if not (regexMatch "-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----" $key) -}}
The tls.key of the Secret {{ $name }} (ssl.certificate.existingSecret) holds no
private key in PEM form (-----BEGIN PRIVATE KEY-----), so the gateway serves
host with a temporary certificate, which browsers refuse. Put the
certificate's private key in it, then:

{{ $create }}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

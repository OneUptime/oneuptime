# Your own certificate authorities

OneUptime trusts the public certificate authorities. To also trust your own,
for an SMTP relay, an SSO provider, a webhook, a monitored site or a proxy
that inspects TLS:

1. Put their certificates, in PEM form, in one file in this folder, for
   example `certs/ca-certificates.pem`.
2. Name the file in `config.env`:

   ```
   TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
   ```

3. Run `npm start`.

See https://oneuptime.com/docs/installation/docker-compose#trust-your-own-certificate-authority

# Your own certificate for HOST

To serve HOST over HTTPS with a certificate you already have, from your own
certificate authority, a wildcard or one you bought:

1. Put the certificate, followed by its chain, and its private key, each in
   PEM form, in this folder, for example `certs/oneuptime.crt` and
   `certs/oneuptime.key`.
2. Name them in `config.env`:

   ```
   SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
   SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
   ```

3. Run `npm start`.

Docker Compose mounts this folder, read-only, in the ingress, which reads the
two files again every minute: to renew the certificate, copy the new files
over the old ones.

See https://oneuptime.com/docs/installation/docker-compose#use-your-own-certificate

# This folder

Git ignores every file in this folder but this one, so your certificates stay
on this server.

Docker Compose mounts this README in OneUptime's containers when
`TRUSTED_CA_CERTIFICATES_FILE` names no file, because Docker mounts only a
file that is there. Nothing reads it. Do not delete it.

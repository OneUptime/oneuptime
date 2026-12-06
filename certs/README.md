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

Git ignores every file in this folder but this one, so your certificates stay
on this server.

Docker Compose mounts this README in OneUptime's containers when
`TRUSTED_CA_CERTIFICATES_FILE` names no file, because Docker mounts only a
file that is there. Nothing reads it. Do not delete it.

See https://oneuptime.com/docs/installation/docker-compose#trust-your-own-certificate-authority

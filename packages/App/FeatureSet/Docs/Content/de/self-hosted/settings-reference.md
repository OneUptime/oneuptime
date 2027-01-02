# Einstellungsreferenz

Jede Einstellung, die OneUptime liest: wofür sie da ist, welche Werte sie annimmt, ihr Standardwert, der Wert des Helm-Charts, der sie setzt, und was eine Änderung an ihr erfordert. Mit Docker Compose steht eine Einstellung in `config.env`. Auf Kubernetes steht sie in dem hier genannten Wert des Helm-Charts oder in `extraEnv`, wo das Chart keinen eigenen Wert für sie hat. Mit Docker Compose steht ein Schalter für einen einzelnen Lauf eines Befehls stattdessen vor diesem Befehl: `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`.

Die Einstellungen der Gruppen **OneUptime Cloud only** und **Development and tests only** sind für OneUptime Cloud und für das Entwickeln und Testen von OneUptime gedacht. Ein selbst gehosteter Server braucht keine davon, daher lässt `config.example.env` sie weg: Sie stehen in `config.cloud.example.env`.

:::cards
- [Ihre Einstellungen prüfen](#ihre-einstellungen-prüfen): Finden Sie einen falsch geschriebenen Namen, einen Wert, den OneUptime nicht lesen kann, und ein Geheimnis, das noch auf seinem Platzhalter steht.
- [Was eine Änderung erfordert](#was-eine-änderung-erfordert): Die meisten Einstellungen greifen, wenn Sie `npm start` oder `helm upgrade` ausführen.
- [Sehen, womit Ihr Server läuft](#sehen-womit-ihr-server-läuft): Der Wert jeder Einstellung, und woher er kommt.
:::

## Ihre Einstellungen prüfen

Mit Docker Compose führen Sie dies in dem Ordner aus, in dem `config.env` liegt:

```bash
npm run config -- check
```

Es liest `config.env` so, wie OneUptime die Datei liest, und nennt:

- einen Namen, den OneUptime nicht liest, mit der Einstellung, die Sie wahrscheinlich gemeint haben: `PORT` ist `ONEUPTIME_HTTP_PORT`;
- einen Wert, den OneUptime nicht lesen kann, und den Wert, den es stattdessen verwendet: `DISABLE_INSTANCE_CHECK_IN=yes` ist weder `true` noch `false`;
- einen Wert, den OneUptime liest, aber anders schreibt: `LOG_LEVEL=debug` funktioniert und wird `DEBUG` geschrieben;
- Einstellungen, die nicht zueinander passen, etwa `HTTP_PROTOCOL=https` ohne Zertifikat;
- einen Schalter für einen einzelnen Lauf eines Befehls, der in `config.env` nichts bewirkt: `ONEUPTIME_UPDATE_TO` gehört vor `npm run update`;
- ein Passwort oder einen Schlüssel, der noch auf dem Platzhalter steht, mit dem `config.example.env` ausgeliefert wird.

Es ändert nichts und beendet sich nur dann mit 1, wenn `npm start` den Start verweigern würde. `npm start` und `npm run doctor` sagen dasselbe.

Auf Kubernetes führen Sie es dort aus, wo `kubectl` Ihren Cluster erreicht. Es liest, was das Helm-Chart jedem Container von OneUptime mitgibt, `extraEnv` eingeschlossen:

```bash
npm run config -- check --kubernetes --namespace oneuptime
```

`helm install` und `helm upgrade` nennen außerdem jeden Eintrag in `extraEnv`, der keine Einstellung ist, die OneUptime liest, und ebenso „OneUptime-Zustand“ im Admin-Dashboard.

## Was eine Änderung erfordert

| Eine Änderung erfordert | Was zu tun ist |
| --- | --- |
| npm start / helm upgrade | Ändern Sie sie und führen Sie dann `npm start` mit Docker Compose oder `helm upgrade` auf Kubernetes aus. Jeder Container oder Pod, der sie liest, startet mit dem neuen Wert neu. |
| applies live | Sie ist ein Startwert. Sobald ihre Seite im Admin-Dashboard gespeichert ist, ändern Sie sie dort: Von da an hält die Seite den Wert. |
| its page in the Admin Dashboard: … | Nur ein neuer Server liest sie, ein einziges Mal. Von da an hält diese Seite den Wert: Ändern Sie ihn dort. |
| more than a restart | Was sie eingerichtet hat, behält den alten Wert, etwa das Passwort einer Datenbank. Ihre Anleitung sagt, wie Sie ihn ändern. |
| set in the shell, for one run of … | Ein Schalter für einen einzelnen Lauf des genannten Befehls. Setzen Sie ihn vor diesen Befehl, wie in `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: `config.env` gibt ihn nicht weiter, und `npm run config -- check` sagt es, wenn `config.env` einen enthält. |

## Sehen, womit Ihr Server läuft

Im Admin-Dashboard listet **Einstellungen** > **Konfiguration** jede Einstellung mit dem Wert auf, mit dem OneUptime läuft, woher er kommt und ob er gültig ist. Ein Geheimnis wird nur als festgelegt, Platzhalter oder nicht festgelegt angezeigt. Das Support-Paket listet dasselbe auf, ohne die Geheimnisse.

Auf Kubernetes wird eine Einstellung, die für verschiedene Teile von OneUptime unterschiedlich gesetzt ist, etwa ein Log-Level nur für die Worker, für jeden Teil angezeigt.

<!-- Everything below is made by npm run generate-settings from Scripts/Settings/Config/Settings/: change it there. -->

## Start here

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `HOST` | The domain name or IP address people open OneUptime at, without http://. | text | `localhost` | `host` | npm start / helm upgrade |

## HTTPS

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `PROVISION_SSL` | Whether OneUptime gets and renews a certificate for HOST from Let's Encrypt itself. | true or false, exactly as written | `false` | `ssl.provision` | npm start / helm upgrade |
| `SSL_CERTIFICATE_FILE` | Your own certificate for HOST, followed by its chain: a PEM file in the certs folder beside config.env, which the ingress serves HOST over HTTPS with. | text |  | `ssl.certificate.existingSecret` | npm start / helm upgrade |
| `SSL_CERTIFICATE_KEY_FILE` | The private key of SSL_CERTIFICATE_FILE, without a passphrase: a PEM file in the certs folder beside config.env. | text |  | `ssl.certificate.existingSecret` | npm start / helm upgrade |
| `HTTP_PROTOCOL` | How people reach OneUptime: http, or https once it has a certificate. | http or https, exactly as written | `http` | `httpProtocol` | npm start / helm upgrade |
| `HSTS_MAX_AGE_SECONDS` | How long a browser keeps to HTTPS for HOST once OneUptime has told it to. | text |  | extraEnv | npm start / helm upgrade |
| `LETS_ENCRYPT_NOTIFICATION_EMAIL` | Where Let's Encrypt writes when a certificate is about to expire. | text |  | `letsEncrypt.email` | npm start / helm upgrade |
| `LETS_ENCRYPT_ACCOUNT_KEY` | The Let's Encrypt account's key: left empty, OneUptime makes one and keeps it in its database. | a secret |  | `letsEncrypt.accountKey` | npm start / helm upgrade |
| `LETS_ENCRYPT_ACCOUNT_KEY_FILE` | A file that holds LETS_ENCRYPT_ACCOUNT_KEY, read in its place. | text |  |  | npm start / helm upgrade |

## Secrets

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `ONEUPTIME_SECRET` | Signs what OneUptime's services send each other: the same in every one of them. | a secret |  | `oneuptimeSecret` | npm start / helm upgrade |
| `REGISTER_PROBE_KEY` | The key a probe of your own registers with. | a secret |  | `registerProbeKey` | npm start / helm upgrade |
| `DATABASE_PASSWORD` | PostgreSQL's password. | a secret |  | `externalPostgres.password`, `postgresql.auth.postgresPassword` | more than a restart: see [its guide](/docs/installation/docker-compose#das-datenbankpasswort-ändern) |
| `CLICKHOUSE_PASSWORD` | ClickHouse's password. | a secret |  | `externalClickhouse.password`, `clickhouse.auth.password` | npm start / helm upgrade |
| `VALKEY_PASSWORD` | Valkey's password. | a secret |  | `externalValkey.password`, `valkey.auth.password` | npm start / helm upgrade |
| `ENCRYPTION_SECRET` | Encrypts the credentials OneUptime stores: keep it, and back it up with the database. | a secret |  | `encryptionSecret` | more than a restart: see [its guide](/docs/self-hosted/secrets#encryption_secret-rotieren) |
| `GLOBAL_PROBE_1_KEY` | The key of the first probe Docker Compose runs. | a secret |  | `probes.one.key` | npm start / helm upgrade |
| `GLOBAL_PROBE_2_KEY` | The key of the second probe Docker Compose runs. | a secret |  |  | npm start / helm upgrade |
| `ONEUPTIME_SETUP_TOKEN` | Only a sign-up link that holds it creates a new server's first account. | a secret |  |  | npm start / helm upgrade |
| `ALLOW_ENCRYPTION_SECRET_MISMATCH` | Starts OneUptime even when ENCRYPTION_SECRET does not match the one the data was written with. | true or false |  |  | npm start / helm upgrade |
| `CLICKHOUSE_PASSWORD_FILE` | A file that holds CLICKHOUSE_PASSWORD, read in its place. | text |  |  | npm start / helm upgrade |
| `DATABASE_PASSWORD_FILE` | A file that holds DATABASE_PASSWORD, read in its place. | text |  |  | more than a restart: see [its guide](/docs/installation/docker-compose#das-datenbankpasswort-ändern) |
| `ENCRYPTION_SECRET_FILE` | A file that holds ENCRYPTION_SECRET, read in its place. | text |  |  | more than a restart: see [its guide](/docs/self-hosted/secrets#encryption_secret-rotieren) |
| `ENCRYPTION_SECRET_PREVIOUS` | The ENCRYPTION_SECRET before a rotation, read while the rotation runs. | a secret |  |  | npm start / helm upgrade |
| `ENCRYPTION_SECRET_PREVIOUS_FILE` | A file that holds ENCRYPTION_SECRET_PREVIOUS, read in its place. | text |  | `encryptionSecretRotation.previousSecret.file` | npm start / helm upgrade |
| `ONEUPTIME_SECRET_FILE` | A file that holds ONEUPTIME_SECRET, read in its place. | text |  |  | npm start / helm upgrade |
| `REGISTER_PROBE_KEY_FILE` | A file that holds REGISTER_PROBE_KEY, read in its place. | text |  |  | npm start / helm upgrade |
| `VALKEY_PASSWORD_FILE` | A file that holds VALKEY_PASSWORD, read in its place. | text |  |  | npm start / helm upgrade |

## Ports

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `ONEUPTIME_HTTP_PORT` | The port OneUptime answers HTTP on: 80 unless something else uses it. | text |  |  | npm start / helm upgrade |
| `STATUS_PAGE_HTTPS_PORT` | The port OneUptime answers HTTPS on. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_OTLP_GRPC_PORT` | The port OneUptime's ingress takes OTLP over gRPC on, without TLS: empty closes it. | text |  |  | npm start / helm upgrade |

## Behind a proxy of your own

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `TRUSTED_PROXY_HOPS` | How many proxies of your own sit in front of OneUptime, so it finds each visitor's real address. | a whole number, 0 or more | `1` |  | npm start / helm upgrade |
| `INGRESS_PROXY_PROTOCOL` | Whether the ingress takes the PROXY protocol from a load balancer that ends each connection itself, for each visitor's address. | true or false, exactly as written |  |  | npm start / helm upgrade |
| `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` | The addresses and CIDR ranges the load balancer connects from, comma-separated: the visitor's address is taken from their connections alone. | text |  |  | npm start / helm upgrade |
| `TRUSTED_GEO_COUNTRY_HEADER` | The header your proxy puts a visitor's country in, for security emails. | text |  | `trustedGeoHeaders.country` | npm start / helm upgrade |
| `TRUSTED_GEO_REGION_HEADER` | The header your proxy puts a visitor's region in, for security emails. | text |  | `trustedGeoHeaders.region` | npm start / helm upgrade |
| `TRUSTED_GEO_CITY_HEADER` | The header your proxy puts a visitor's city in, for security emails. | text |  | `trustedGeoHeaders.city` | npm start / helm upgrade |

## An outbound proxy

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `HTTPS_PROXY` | The proxy this server's https:// requests to the internet go through, when it reaches the internet only through one. | a secret |  | `outboundProxy.httpsProxy` | npm start / helm upgrade |
| `HTTP_PROXY` | The proxy this server's http:// requests to the internet go through. | a secret |  | `outboundProxy.httpProxy` | npm start / helm upgrade |
| `NO_PROXY` | More hosts to reach directly, not through the outbound proxy, separated by commas: OneUptime's own services always are. | text |  | `outboundProxy.noProxy` | npm start / helm upgrade |

## Your own certificate authority

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `TRUSTED_CA_CERTIFICATES_FILE` | A PEM file of your own certificate authorities' certificates on this server, which OneUptime then trusts besides the public ones. | text |  |  | npm start / helm upgrade |

## Status pages, dashboards and forms on custom domains

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `STATUS_PAGE_CNAME_RECORD` | What a custom domain's CNAME record points at: HOST's name, for status pages, dashboards and forms. | text |  | `statusPage.cnameRecord` | npm start / helm upgrade |
| `DASHBOARD_CNAME_RECORD` | What a public dashboard's custom domain points at, as STATUS_PAGE_CNAME_RECORD. | text |  | `dashboard.cnameRecord` | npm start / helm upgrade |
| `CUSTOM_DOMAIN_CERTIFICATES` | Who gives custom domains their certificates: letsencrypt for free ones. | text |  | `letsEncrypt.enabled` | npm start / helm upgrade |
| `CUSTOM_DOMAIN_CERTIFICATE_EMAILS` | Whether the Project Owners are emailed when a custom domain's certificate is about to stop working. | true or false | `true` | `letsEncrypt.customDomainCertificateEmails` | npm start / helm upgrade |

## Version and edition

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `APP_TAG` | The release of OneUptime's images to run, and with it the edition. | text |  | `image.type` | npm start / helm upgrade |
| `IS_ENTERPRISE_EDITION` | No longer read: the image APP_TAG picks decides the edition. | true or false, exactly as written | `false` | `image.type` | npm start / helm upgrade |
| `IMAGE_REGISTRY` | The registry every image is pulled from instead of Docker Hub, each under its own name: for a server that cannot reach Docker Hub. | text |  | `global.imageRegistry` | npm start / helm upgrade |
| `ENTERPRISE_LICENSE_SERVER_URL` | Where the Enterprise Edition checks its license. | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_LICENSE_TOKEN` | A signed Ed25519 offline Enterprise license token supplied declaratively via environment variable instead of the Admin Dashboard. | a secret |  |  | npm start / helm upgrade |
| `ENTERPRISE_LICENSE_TOKEN_FILE` | Path to a mounted file holding a signed Ed25519 offline Enterprise license token; re-read every 60 seconds for zero-downtime secret rotation. | a secret |  | `enterpriseLicense.offlineToken.existingSecret.name` | npm start / helm upgrade |
| `ONEUPTIME_ALLOW_MAJOR_SKIP` | Lets npm run update skip a major release. | text |  |  | set in the shell, for one run of npm run update |
| `SKIP_PRE_UPGRADE_BACKUP` | Lets an upgrade migrate without the backup the Enterprise Edition's backups take before its migrations. | true or false | `false` | `migrate.preUpgradeBackup.skip` | npm start / helm upgrade |

## Backups

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `DATABASE_PUBLISHED_PORT` | The port PostgreSQL is published on, on this server's loopback address only. | a whole number | `5400` |  | npm start / helm upgrade |
| `DATABASE_BACKUP_DIRECTORY` | Where npm run backup writes its dumps. | text |  |  | npm start / helm upgrade |
| `DATABASE_BACKUP_HOST` | The PostgreSQL npm run backup dumps. | text |  |  | npm start / helm upgrade |
| `DATABASE_BACKUP_PORT` | The port of the PostgreSQL npm run backup dumps. | text |  |  | npm start / helm upgrade |
| `DATABASE_BACKUP_NAME` | The database npm run backup dumps. | text |  |  | npm start / helm upgrade |
| `DATABASE_BACKUP_USERNAME` | The user npm run backup dumps the database as. | a secret |  |  | npm start / helm upgrade |
| `DATABASE_BACKUP_PASSWORD` | That user's password. | a secret |  |  | npm start / helm upgrade |
| `BACKUP_KEEP_DAYS` | How many days of backups npm run backup keeps. | text |  |  | npm start / helm upgrade |
| `BACKUP_SCHEDULE` | Whether npm start schedules npm run backup every day. | text |  |  | npm start / helm upgrade |
| `BACKUP_AT` | When the daily backup runs, as HH:MM in this server's time. | text |  |  | npm start / helm upgrade |
| `BACKUP_VERIFY` | Whether npm run backup checks once a week that a backup restores: weekly, or empty for never. | text |  |  | npm start / helm upgrade |
| `BACKUP_OFFSITE_DESTINATION` | Where each backup is copied off this server. | a secret |  |  | npm start / helm upgrade |
| `BACKUP_OFFSITE_ENDPOINT` | The S3-compatible endpoint of that destination. | text |  |  | npm start / helm upgrade |
| `BACKUP_OFFSITE_REGION` | The region of that destination. | text |  |  | npm start / helm upgrade |
| `BACKUP_OFFSITE_ACCESS_KEY_ID` | The access key of that destination. | a secret |  |  | npm start / helm upgrade |
| `BACKUP_OFFSITE_SECRET_ACCESS_KEY` | The secret of that access key. | a secret |  |  | npm start / helm upgrade |
| `BACKUP_OFFSITE_SSH_KEY` | The SSH key for an SFTP destination. | a secret |  |  | npm start / helm upgrade |
| `BACKUP_OFFSITE_INCLUDE_CONFIG` | Whether config.env is copied there too, encrypted. | text |  |  | npm start / helm upgrade |
| `BACKUP_OFFSITE_PASSPHRASE` | The passphrase config.env is encrypted with there. | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_NATIVE_BACKUP` | Whether npm run backup backs up ClickHouse too. | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_BACKUP_DESTINATION` | Where ClickHouse's backup goes. | text |  |  | npm start / helm upgrade |
| `DATABASE_RESTORE_HOST` | The PostgreSQL npm run restore restores into. | text |  |  | npm start / helm upgrade |
| `DATABASE_RESTORE_DIRECTORY` | Where npm run restore finds the dump. | text |  |  | npm start / helm upgrade |
| `DATABASE_RESTORE_PORT` | The port of the PostgreSQL npm run restore restores into. | text |  |  | npm start / helm upgrade |
| `DATABASE_RESTORE_NAME` | The database npm run restore restores into. | text |  |  | npm start / helm upgrade |
| `DATABASE_RESTORE_USERNAME` | The user npm run restore restores as. | a secret |  |  | npm start / helm upgrade |
| `DATABASE_RESTORE_PASSWORD` | That user's password. | a secret |  |  | npm start / helm upgrade |
| `DATABASE_RESTORE_FILENAME` | The dump npm run restore restores. | text |  |  | npm start / helm upgrade |

## Update checks, and what OneUptime sends about itself

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `DISABLE_UPDATE_CHECK` | Stops the daily check for a newer release and for security advisories. | true or false | `false` | `updateCheck.disabled` | npm start / helm upgrade |
| `LATEST_RELEASE_CHECK_URL` | A mirror the update check asks instead of GitHub. | text | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` | `updateCheck.url` | npm start / helm upgrade |
| `SECURITY_ADVISORIES_CHECK_URL` | A mirror the security advisory check asks instead of GitHub. | text | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` | `updateCheck.securityAdvisoriesUrl` | npm start / helm upgrade |
| `DISABLE_INSTANCE_CHECK_IN` | Stops the daily message that tells oneuptime.com this server's address and version. | true or false | `false` | `instanceCheckIn.disabled` | npm start / helm upgrade |
| `SELF_HEARTBEAT_URL` | An address OneUptime calls every minute while it is well, for a monitor outside it. | a secret |  | `selfMonitoring.heartbeatUrl` | npm start / helm upgrade |
| `SELF_HEARTBEAT_SECRET` | The secret sent with each heartbeat, as Authorization: Bearer, for a monitor that requires one. | a secret |  | `selfMonitoring.heartbeatSecret` | npm start / helm upgrade |
| `DISABLE_TELEMETRY_FOR_APP` | Keeps the app from sending its own traces, logs and metrics. | true or false |  | `app.disableTelemetryCollection`, `worker.disableTelemetryCollection`, `telemetryWriter.disableTelemetryCollection`, `ingest.disableTelemetryCollection` | npm start / helm upgrade |
| `DISABLE_TELEMETRY_FOR_PROBE` | Keeps the probes from sending their own traces, logs and metrics. | true or false |  | `probes.one.disableTelemetryCollection` | npm start / helm upgrade |
| `DISABLE_TELEMETRY_FOR_INGRESS` | Keeps the ingress from sending its own traces, logs and metrics. | true or false |  | `nginx.disableTelemetryCollection` | npm start / helm upgrade |
| `DISABLE_TELEMETRY_FOR_RUNNER` | Keeps the Runner from sending its own traces, logs and metrics. | true or false |  | `globalRunner.disableTelemetryCollection` | npm start / helm upgrade |

## LLM provider

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `GLOBAL_LLM_PROVIDER_TYPE` | The kind of LLM provider every project can use, set up as the server starts. | text |  | extraEnv | npm start / helm upgrade |
| `GLOBAL_LLM_PROVIDER_NAME` | That provider's name, as projects see it. | text | `Global LLM Provider` | extraEnv | npm start / helm upgrade |
| `GLOBAL_LLM_PROVIDER_DESCRIPTION` | That provider's description, as projects see it. | text |  | extraEnv | npm start / helm upgrade |
| `GLOBAL_LLM_PROVIDER_BASE_URL` | The address OneUptime reaches that provider at. | text |  | extraEnv | npm start / helm upgrade |
| `GLOBAL_LLM_PROVIDER_MODEL_NAME` | The model OneUptime asks. | text |  | extraEnv | npm start / helm upgrade |
| `GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME` | A faster model for quick answers. | text |  | extraEnv | npm start / helm upgrade |
| `GLOBAL_LLM_PROVIDER_API_KEY` | That provider's API key. | a secret |  | extraEnv | npm start / helm upgrade |

## Docker Compose

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `ENVIRONMENT` | This supports test \| production \| development \| ci. | text |  | `nodeEnvironment` | npm start / helm upgrade |
| `COMPOSE_PROJECT_NAME` | What is the name of the docker compose project. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_COMPOSE_OVERLAY` |  | text |  |  | npm start / helm upgrade |
| `DOCTOR_SCHEDULE` | How often npm run doctor -- --report checks this server and tells OneUptime Health what it found: 5m, 10m, 15m, 30m or 1h, or off. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_CONFIG_FILE` |  | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_KEEP_OLD_DEFAULTS` |  | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_KEEP_OLD_IMAGES` | true keeps the images of the release npm run update or npm run rollback left behind. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_RUN_BACKUP` | true has npm run update back up the database before it changes anything. | text |  |  | set in the shell, for one run of npm run update |
| `ONEUPTIME_SETUP_WAIT_SECONDS` | How long npm run finish-setup waits for the certificate, a global probe and the admin account, in seconds. | a whole number of seconds, 0 or more | `300` |  | set in the shell, for one run of npm run finish-setup |
| `ONEUPTIME_SKIP_BACKUP` | true has npm run update go on without the backup it takes first. | text |  |  | set in the shell, for one run of npm run update |
| `ONEUPTIME_SKIP_DISK_CHECK` | true lets npm run update pull the new release's images when the disk has less room than they need. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_UPGRADE_ACCEPT_FINDINGS` | true lets npm run upgrade start when npm run doctor finds something to fix. | text |  |  | set in the shell, for one run of npm run upgrade |
| `ONEUPTIME_SKIP_PREFLIGHT` | true starts OneUptime without npm start's checks of this server, and skips the checks npm run update, npm run rollback and npm run upgrade run before they pull the images: in config.env for every run, or for one run, ONEUPTIME_SKIP_PREFLIGHT=true npm start. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_TIERS_ON_OTHER_HOSTS` |  | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_UPDATE_TO` | The release npm run update moves to, such as 18.3.0, instead of the newest one APP_TAG follows. | text |  |  | set in the shell, for one run of npm run update |
| `ONEUPTIME_UPDATE_BUNDLE` | The folder of a release bundle air-gap.sh save --compose made, which npm run update and npm run rollback take the release from, with no network. | text |  |  | set in the shell, for one run of npm run update |

## Memory limits

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | The most memory each of these may take, so that a busy moment in one makes it work within its own limit rather than run the whole server out of memory. | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse's memory, in bytes. | text |  |  | npm start / helm upgrade |
| `VALKEY_MAX_MEMORY` | Valkey's memory ("2gb", "512mb", or bytes. | text |  | `valkey.maxmemory` | npm start / helm upgrade |
| `SCALE_VALKEY_MAX_MEMORY` | Valkey's memory under the scale overlay (docker-compose.scale.yml), which reads this one instead of VALKEY_MAX_MEMORY. | text |  |  | npm start / helm upgrade |
| `VALKEY_APPEND_ONLY` |  | yes or no, exactly as written |  | `valkey.master.persistence.enabled` | npm start / helm upgrade |
| `ONEUPTIME_MEMORY_SIZED_FOR` | The memory, in bytes, npm start sized the limits above for, which it writes here. | text |  |  | npm start / helm upgrade |

## Datastores

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `CLICKHOUSE_USER` | Clickhouse Settings | a secret |  | `externalClickhouse.username` | npm start / helm upgrade |
| `CLICKHOUSE_DATABASE` |  | text | `oneuptime` | `externalClickhouse.database` | npm start / helm upgrade |
| `CLICKHOUSE_HOST` |  | text | `clickhouse` | `externalClickhouse.host` | npm start / helm upgrade |
| `CLICKHOUSE_PORT` |  | a whole number | `8123` | `externalClickhouse.port` | npm start / helm upgrade |
| `CLICKHOUSE_MAX_OPEN_CONNECTIONS` | Per-container ClickHouse connection pool ceilings. | a whole number, 1 or more | `100` | `app.clickhouseMaxOpenConnections`, `worker.clickhouseMaxOpenConnections`, `telemetryWriter.clickhouseMaxOpenConnections` | npm start / helm upgrade |
| `CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS` | The connections to ClickHouse that writing telemetry may hold: CLICKHOUSE_MAX_OPEN_CONNECTIONS's number when unset. | a whole number, 1 or more |  | `app.clickhouseIngestMaxOpenConnections`, `worker.clickhouseIngestMaxOpenConnections`, `telemetryWriter.clickhouseIngestMaxOpenConnections` | npm start / helm upgrade |
| `CLICKHOUSE_COMPRESSION_REQUEST` | How telemetry inserts go to ClickHouse. | text |  | extraEnv | npm start / helm upgrade |
| `CLICKHOUSE_INSERT_COMPRESSION` |  | text |  | extraEnv | npm start / helm upgrade |
| `CLICKHOUSE_MAX_CONCURRENT_QUERIES` | Bundled ClickHouse server memory and concurrency limits (applied via from_env in Clickhouse/config.d/memory-and-concurrency.xml). | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_MARK_CACHE_SIZE` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` |  | text |  |  | npm start / helm upgrade |
| `DATABASE_PORT` | Postgres DB Settings. | a whole number | `5432` | `externalPostgres.port` | npm start / helm upgrade |
| `DATABASE_USERNAME` |  | a secret |  | `externalPostgres.username` | npm start / helm upgrade |
| `DATABASE_NAME` |  | text | `oneuptimedb` | `externalPostgres.database`, `postgresql.auth.database` | npm start / helm upgrade |
| `DATABASE_HOST` |  | text | `postgres` | `externalPostgres.host` | npm start / helm upgrade |
| `POSTGRES_VERSION` | The bundled PostgreSQL's major version: npm start sets 17 for a new install, and npm run upgrade-postgres moves an older one's data to it. | text |  | `postgresql.image.tag` | more than a restart: see [its guide](/docs/installation/docker-compose#postgresql-auf-eine-neuere-hauptversion-bringen) |
| `POSTGRES_VOLUME` | The Docker volume the bundled PostgreSQL keeps its data in: postgres, or postgres-17 once npm run upgrade-postgres has moved it. | text |  |  | more than a restart: see [its guide](/docs/installation/docker-compose#postgresql-auf-eine-neuere-hauptversion-bringen) |
| `POSTGRES_SHM_SIZE` | Bundled PostgreSQL memory, shared-memory, and connection tuning. | text |  | `postgresql.primary.shmVolume.sizeLimit` | npm start / helm upgrade |
| `POSTGRES_MAX_CONNECTIONS` |  | text |  |  | npm start / helm upgrade |
| `POSTGRES_SHARED_BUFFERS` |  | text |  |  | npm start / helm upgrade |
| `POSTGRES_EFFECTIVE_CACHE_SIZE` |  | text |  |  | npm start / helm upgrade |
| `POSTGRES_WORK_MEM` |  | text |  |  | npm start / helm upgrade |
| `POSTGRES_MAINTENANCE_WORK_MEM` |  | text |  |  | npm start / helm upgrade |
| `POSTGRES_AUTOVACUUM_WORK_MEM` |  | text |  |  | npm start / helm upgrade |
| `POSTGRES_AUTOVACUUM_MAX_WORKERS` |  | text |  |  | npm start / helm upgrade |
| `POSTGRES_VOLUME_SIZE_BYTES` | The size of the disk PostgreSQL keeps its data on, in bytes or as 500G or 500Gi, when that disk is its own. | text |  | `postgresql.primary.persistence.size`, `postgresOperator.cnpg.persistence.size`, `externalPostgres.volumeSize` | npm start / helm upgrade |
| `PGBOUNCER_BACKEND_HOST` | The pgbouncer profile of the scale overlay (docker-compose.scale.yml). | text |  |  | npm start / helm upgrade |
| `PGBOUNCER_BACKEND_PORT` |  | text |  |  | npm start / helm upgrade |
| `PGBOUNCER_POOL_MODE` |  | text |  | `pgbouncer.poolMode` | npm start / helm upgrade |
| `PGBOUNCER_MAX_CLIENT_CONN` |  | a whole number |  | `pgbouncer.maxClientConn` | npm start / helm upgrade |
| `PGBOUNCER_DEFAULT_POOL_SIZE` |  | a whole number |  | `pgbouncer.defaultPoolSize` | npm start / helm upgrade |
| `PGBOUNCER_MAX_DB_CONNECTIONS` |  | a whole number |  | `pgbouncer.maxDbConnections` | npm start / helm upgrade |
| `PGBOUNCER_SERVER_IDLE_TIMEOUT` |  | a whole number of milliseconds |  | `pgbouncer.serverIdleTimeoutSeconds` | npm start / helm upgrade |
| `PGBOUNCER_QUERY_WAIT_TIMEOUT` |  | a whole number of milliseconds |  | `pgbouncer.queryWaitTimeoutSeconds` | npm start / helm upgrade |
| `DATABASE_SSL_REJECT_UNAUTHORIZED` | Whether PostgreSQL's certificate is checked. config.example.env sets it to true, and the Helm chart checks it on a new install. Unset, it is checked when TLS has no CA, certificate or key, and not when it has one, as before. | true or false |  | `externalPostgres.ssl.verify`, `externalPostgres.ssl.rejectUnauthorized` | npm start / helm upgrade |
| `DATABASE_SSL_CA` |  | a secret |  | `externalPostgres.ssl.ca` | npm start / helm upgrade |
| `DATABASE_SSL_KEY` |  | a secret |  | `externalPostgres.ssl.key` | npm start / helm upgrade |
| `DATABASE_SSL_CERT` |  | a secret |  | `externalPostgres.ssl.cert` | npm start / helm upgrade |
| `DATABASE_SSL_ENABLED` |  | true or false |  | `externalPostgres.ssl.enabled` | npm start / helm upgrade |
| `VALKEY_HOST` | Cache settings. | text |  | `externalValkey.host` | npm start / helm upgrade |
| `VALKEY_PORT` |  | a whole number |  | `externalValkey.port` | npm start / helm upgrade |
| `VALKEY_DB` |  | a whole number, 0 or more | `0` | `externalValkey.database` | npm start / helm upgrade |
| `VALKEY_USERNAME` |  | a secret |  | `externalValkey.username` | npm start / helm upgrade |
| `VALKEY_TLS_CA` |  | a secret |  | `externalValkey.tls.ca` | npm start / helm upgrade |
| `VALKEY_TLS_SENTINEL_MODE` |  | true or false | `false` | `externalValkey.tls.sentinelMode` | npm start / helm upgrade |
| `VALKEY_TLS_ENABLED` |  | true or false | `false` | `externalValkey.tls.enabled` | npm start / helm upgrade |
| `CLICKHOUSE_BACKGROUND_MAX_BYTES_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_BACKGROUND_MAX_RESULT_ROWS` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_BACKGROUND_MAX_ROWS_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_CLUSTER_NAME` |  | text | `oneuptime` |  | npm start / helm upgrade |
| `CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS` | How long an ON CLUSTER statement of the migrations waits for every ClickHouse host, in seconds (distributed_ddl_task_timeout): 0 queues it and answers at once, a negative number sets no limit on the server. Unset, ClickHouse's own 180. | a whole number |  |  | npm start / helm upgrade |
| `CLICKHOUSE_EXPORT_MAX_BYTES_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_EXPORT_MAX_RESULT_ROWS` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_EXPORT_MAX_ROWS_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_INTERACTIVE_MAX_BYTES_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_INTERACTIVE_MAX_RESULT_ROWS` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_IS_HOST_HTTPS` |  | true or false | `false` | `externalClickhouse.isHostHttps` | npm start / helm upgrade |
| `CLICKHOUSE_KEEP_ALIVE_IDLE_SOCKET_TTL_MS` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_READ_HOST` | A ClickHouse endpoint the server sends its reads to: dashboards, searches and the analytics API. Inserts, deletes, migrations, what acts on what it reads, and the reads of ClickHouse's own system tables still go to CLICKHOUSE_HOST. Unset, everything goes to CLICKHOUSE_HOST. | text |  | `externalClickhouse.readReplica.host` | npm start / helm upgrade |
| `CLICKHOUSE_READ_MAX_BYTES_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_READ_MAX_RESULT_ROWS` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_READ_MAX_ROWS_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_READ_PASSWORD` | The password of the user the reads go to CLICKHOUSE_READ_HOST as; unset, CLICKHOUSE_PASSWORD. | a secret |  | `externalClickhouse.readReplica.password` | npm start / helm upgrade |
| `CLICKHOUSE_READ_PORT` | The port of CLICKHOUSE_READ_HOST; unset, CLICKHOUSE_PORT. | a whole number |  | `externalClickhouse.readReplica.port` | npm start / helm upgrade |
| `CLICKHOUSE_READ_USER` | CLICKHOUSE_READ_USERNAME's other name, which it wins over. | a secret |  |  | npm start / helm upgrade |
| `CLICKHOUSE_READ_USERNAME` | The user the reads go to CLICKHOUSE_READ_HOST as; unset, CLICKHOUSE_USER. | a secret |  | `externalClickhouse.readReplica.username` | npm start / helm upgrade |
| `CLICKHOUSE_SHARDING_KEY` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_SUGGESTION_MAX_BYTES_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_SUGGESTION_MAX_RESULT_ROWS` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_SUGGESTION_MAX_ROWS_TO_READ` |  | text |  |  | npm start / helm upgrade |
| `CLICKHOUSE_TLS_CA` |  | a secret |  | `externalClickhouse.tls.ca` | npm start / helm upgrade |
| `CLICKHOUSE_TLS_CERT` |  | a secret |  | `externalClickhouse.tls.cert` | npm start / helm upgrade |
| `CLICKHOUSE_TLS_ENABLED` |  | true or false | `false` | `externalClickhouse.tls.enabled` | npm start / helm upgrade |
| `CLICKHOUSE_TLS_KEY` |  | a secret |  | `externalClickhouse.tls.key` | npm start / helm upgrade |
| `DATABASE_CONNECTION_MAX_LIFETIME_MS` | How old a PostgreSQL connection the server uses may be before it is replaced; 0 keeps it. | a whole number of milliseconds, 0 or more | `600000` |  | npm start / helm upgrade |
| `DATABASE_CONNECTION_TIMEOUT_MS` |  | a whole number of milliseconds, 1 or more | `5000` |  | npm start / helm upgrade |
| `DATABASE_DIRECT_HOST` | PostgreSQL's own address, when DATABASE_HOST is a connection pooler that hands out its connections by transaction: queue workers hear of new jobs there, on one connection a process, and migrations hold their locks there. Unset behind such a pooler, each job starts up to 10 seconds late, and the log says so. The PgBouncer that OneUptime brings needs none. | text |  | `externalPostgres.direct.host` | npm start / helm upgrade |
| `DATABASE_DIRECT_PORT` | The port of DATABASE_DIRECT_HOST; unset, 5432. Set alone, another port of DATABASE_HOST, such as the one a pooler hands out whole sessions on. | a whole number |  | `externalPostgres.direct.port` | npm start / helm upgrade |
| `DATABASE_DISABLE_JIT` | The server asks PostgreSQL for jit = off, so a short query does not pay to be compiled. false leaves PostgreSQL its own setting. | true or false | `true` |  | npm start / helm upgrade |
| `DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS` | How long a transaction of the server may sit idle before PostgreSQL ends its session (idle_in_transaction_session_timeout); 0, no limit. | a whole number of milliseconds, 0 or more | `60000` |  | npm start / helm upgrade |
| `DATABASE_IDLE_SESSION_TIMEOUT_MS` | How long a connection of the server may sit idle before PostgreSQL closes it (idle_session_timeout, PostgreSQL 14 or later); keep it above DATABASE_IDLE_TIMEOUT_MS. The queue's listeners and the sessions that hold a job's lock keep theirs open. 0, no limit. | a whole number of milliseconds, 0 or more | `300000` |  | npm start / helm upgrade |
| `DATABASE_IDLE_TIMEOUT_MS` | How long the server keeps a PostgreSQL connection it is not using; 0 keeps it. | a whole number of milliseconds, 0 or more | `30000` |  | npm start / helm upgrade |
| `DATABASE_KEEPALIVE_INITIAL_DELAY_MS` | PostgreSQL probes a connection of the server once it has been idle this long (tcp_keepalives_idle, in whole seconds), so the session of a server that died is closed; 0 leaves it to the operating system. OneUptime notices a PostgreSQL that is gone by DATABASE_QUERY_TIMEOUT_MS. | a whole number of milliseconds, 0 or more | `10000` |  | npm start / helm upgrade |
| `DATABASE_LOCK_TIMEOUT_MS` | How long a statement of the server waits for a lock before PostgreSQL gives up on it (lock_timeout); 0 waits as long as it takes. | a whole number of milliseconds, 0 or more | `3000` |  | npm start / helm upgrade |
| `DATABASE_MAX_OPEN_CONNECTIONS` |  | a whole number, 1 or more | `50` |  | npm start / helm upgrade |
| `DATABASE_MAX_QUEUE_JOB_CONNECTIONS` | How many of its PostgreSQL connections a server's queue jobs hold at once, never more than DATABASE_MAX_OPEN_CONNECTIONS. Unset, what a fifth of the pool for requests and the probes' shares leave: 28 of 50. On a server that takes no ingress traffic (RECEIVES_INGRESS_TRAFFIC=false), the whole pool. | a whole number, 1 or more |  |  | npm start / helm upgrade |
| `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES` | How long the migrations of an upgrade wait for the backup taken before them, in minutes, with the Enterprise Edition's backups set up. | a whole number, 1 or more | `60` | `migrate.preUpgradeBackup.timeoutMinutes` | npm start / helm upgrade |
| `DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS` | How long a schema migration that ran out of DATABASE_MIGRATION_LOCK_TIMEOUT_MS keeps being tried again before the migrations fail; 0 never tries again. | a whole number of milliseconds, 0 or more | `600000` |  | npm start / helm upgrade |
| `DATABASE_MIGRATION_LOCK_TIMEOUT_MS` | How long a statement of a schema migration waits for a lock before the migration rolls back and is tried again; 0 waits as long as it takes. Keep it below DATABASE_LOCK_TIMEOUT_MS, so the server's queries queued behind a migration are delayed, not failed. | a whole number of milliseconds, 0 or more | `2000` |  | npm start / helm upgrade |
| `DATABASE_MIGRATION_WAIT_TIMEOUT_MS` |  | a whole number of milliseconds, 0 or more | `900000` |  | npm start / helm upgrade |
| `DATABASE_QUERY_TIMEOUT_MS` | How long OneUptime waits for PostgreSQL's answer to a query. Then it cancels the query and closes its connection, so a PostgreSQL that is gone without a word, as after a crash or a failover, holds nothing up for longer. DATABASE_STATEMENT_TIMEOUT_MS and 5 seconds when unset; 0 waits for ever. | a whole number of milliseconds, 0 or more |  |  | npm start / helm upgrade |
| `DATABASE_READ_REPLICA_HOST` | A read replica of DATABASE_HOST the API reads from: counts, and the pages and records of timelines, feeds and logs, while the replica is at most a second behind and no write of the last 5 seconds could be missed. Writes, and every other read, go to DATABASE_HOST. Unset, everything goes to DATABASE_HOST. With CloudNativePG running more than one instance, the chart sets it. | text |  | `externalPostgres.readReplica.host` | npm start / helm upgrade |
| `DATABASE_READ_REPLICA_PASSWORD` | The password of the user the reads go to DATABASE_READ_REPLICA_HOST as; unset, DATABASE_PASSWORD. | a secret |  |  | npm start / helm upgrade |
| `DATABASE_READ_REPLICA_PORT` | The port of DATABASE_READ_REPLICA_HOST; unset, DATABASE_PORT. | a whole number |  | `externalPostgres.readReplica.port` | npm start / helm upgrade |
| `DATABASE_READ_REPLICA_USERNAME` | The user the reads go to DATABASE_READ_REPLICA_HOST as; unset, DATABASE_USERNAME. | a secret |  |  | npm start / helm upgrade |
| `DATABASE_SERVER_AUTO_ARCHIVE_DAYS` | The days without word of a database that OneUptime found by itself, and that nobody changed, after which it is archived: at least 1. | a whole number of days | `7` |  | npm start / helm upgrade |
| `DATABASE_SERVER_AUTO_CREATE_BUDGET` | The databases telemetry and container discovery may add to a project on their own; databases added by hand and archived ones do not count. 0 adds none. | a whole number, 0 or more | `500` |  | npm start / helm upgrade |
| `DATABASE_SERVER_COLLECTOR_STALE_MINUTES` | The minutes without word from a database's collector after which its Engine metrics read Disconnected: at least 10. | a whole number of minutes | `15` |  | npm start / helm upgrade |
| `DATABASE_SERVER_MIN_CALLS` | How many calls to a database the traces must show at one look before OneUptime adds it by itself: at least 1. | a whole number | `10` |  | npm start / helm upgrade |
| `DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS` | A statement of the server slower than this is logged as a warning; 0 logs none. | a whole number of milliseconds, 0 or more | `1000` |  | npm start / helm upgrade |
| `DATABASE_STATEMENT_TIMEOUT_MS` | How long one statement of the server may run before PostgreSQL cancels it (statement_timeout); 0 runs it as long as it takes. Migrations and backups run on connections of their own, without it. | a whole number of milliseconds, 0 or more | `30000` |  | npm start / helm upgrade |
| `REDIS_COMMAND_TIMEOUT_MS` |  | a whole number of milliseconds, 0 or more |  |  | npm start / helm upgrade |
| `REDIS_CONNECT_TIMEOUT_MS` |  | a whole number of milliseconds, 1 or more |  |  | npm start / helm upgrade |
| `REDIS_DB` |  | text |  |  | npm start / helm upgrade |
| `REDIS_HOST` |  | text |  |  | npm start / helm upgrade |
| `REDIS_PASSWORD` |  | a secret |  |  | npm start / helm upgrade |
| `REDIS_PORT` |  | text |  |  | npm start / helm upgrade |
| `REDIS_SENTINELS` |  | text |  |  | npm start / helm upgrade |
| `REDIS_SENTINEL_NAME` |  | text |  |  | npm start / helm upgrade |
| `REDIS_SENTINEL_PASSWORD` |  | a secret |  |  | npm start / helm upgrade |
| `REDIS_SENTINEL_USERNAME` |  | a secret |  |  | npm start / helm upgrade |
| `REDIS_TLS_CA` |  | a secret |  |  | npm start / helm upgrade |
| `REDIS_TLS_CERT` |  | a secret |  |  | npm start / helm upgrade |
| `REDIS_TLS_ENABLED` |  | text |  |  | npm start / helm upgrade |
| `REDIS_TLS_KEY` |  | a secret |  |  | npm start / helm upgrade |
| `REDIS_TLS_SENTINEL_MODE` |  | text |  |  | npm start / helm upgrade |
| `REDIS_USERNAME` |  | a secret |  |  | npm start / helm upgrade |
| `VALKEY_COMMAND_TIMEOUT_MS` | How long a command to Valkey may take while Valkey is connected; 0, no limit. OneUptime does not wait for a Valkey it has no connection to. | a whole number of milliseconds, 0 or more | `5000` |  | npm start / helm upgrade |
| `VALKEY_CONNECT_TIMEOUT_MS` | How long a connection to Valkey may take to open. | a whole number of milliseconds, 1 or more | `10000` |  | npm start / helm upgrade |
| `VALKEY_SENTINELS` |  | text |  |  | npm start / helm upgrade |
| `VALKEY_SENTINEL_NAME` |  | text |  |  | npm start / helm upgrade |
| `VALKEY_SENTINEL_PASSWORD` |  | a secret |  |  | npm start / helm upgrade |
| `VALKEY_SENTINEL_PASSWORD_FILE` |  | text |  |  | npm start / helm upgrade |
| `VALKEY_SENTINEL_USERNAME` |  | a secret |  |  | npm start / helm upgrade |
| `VALKEY_TLS_CERT` |  | a secret |  | `externalValkey.tls.cert` | npm start / helm upgrade |
| `VALKEY_TLS_KEY` |  | a secret |  | `externalValkey.tls.key` | npm start / helm upgrade |

## OneUptime's services inside Docker

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `SERVER_APP_HOSTNAME` | Hostnames and ports of OneUptime's services inside Docker. | text | `localhost` |  | npm start / helm upgrade |
| `APP_PORT` |  | text | `80` |  | npm start / helm upgrade |
| `TEST_SERVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `HOME_PORT` |  | text | `80` |  | npm start / helm upgrade |
| `NGINX_LISTEN_ADDRESS` | Where the ingress listens inside its container. | text |  | `nginx.listenAddress` | npm start / helm upgrade |
| `NGINX_LISTEN_OPTIONS` |  | text |  | `nginx.listenOptions` | npm start / helm upgrade |
| `NGINX_HTTP2` | HTTP/2 for HOST on the ingress's HTTPS port, which it serves itself only with PROVISION_SSL=true or your own certificate (SSL_CERTIFICATE_FILE), and on... | on or off, exactly as written |  | `nginx.http2` | npm start / helm upgrade |
| `NGINX_SSL_PROTOCOLS` | TLS protocol versions accepted by the ingress on HTTPS ports (custom-domain status pages, and HOST with PROVISION_SSL=true or SSL_CERTIFICATE_FILE). | TLSv1.2 TLSv1.3 or TLSv1.3, exactly as written |  | `nginx.sslProtocols` | npm start / helm upgrade |
| `NGINX_SSL_ECDH_CURVE` | OpenSSL TLS key-exchange group list (ssl_ecdh_curve) offered by the ingress. | a secret |  | `nginx.sslEcdhCurve` | npm start / helm upgrade |
| `NGINX_WORKER_PROCESSES` |  | text |  |  | npm start / helm upgrade |
| `NGINX_UPSTREAM_KEEPALIVE` | The ingress's connections to the app. | true or false, exactly as written |  | `nginx.upstreamKeepalive.enabled` | npm start / helm upgrade |
| `NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS` |  | a whole number |  | `nginx.upstreamKeepalive.connections` | npm start / helm upgrade |
| `NGINX_STATUS_PAGE_PROXY_CACHE` | The status page micro-cache. | true or false, exactly as written |  | `nginx.statusPageProxyCache.enabled` | npm start / helm upgrade |
| `NGINX_EDGE_RATE_LIMIT` | Rate limiting of the public status page and dashboard APIs at the ingress. | true or false, exactly as written |  | `nginx.edgeRateLimit.enabled` | npm start / helm upgrade |
| `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` |  | a whole number |  | `nginx.edgeRateLimit.requestsPerSecond` | npm start / helm upgrade |
| `NGINX_EDGE_RATE_LIMIT_BURST` |  | a whole number |  | `nginx.edgeRateLimit.burst` | npm start / helm upgrade |
| `SERVER_HOME_HOSTNAME` |  | text | `localhost` |  | npm start / helm upgrade |

## Probes and the Runner

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `GLOBAL_PROBE_1_NAME` | Global Probes This is in the format of GLOBAL_PROBE_NAME=ProbeName,ProbeDescription,ProbeKey | text |  | `probes.one.name` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_DESCRIPTION` |  | text |  | `probes.one.description` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_MONITORING_WORKERS` |  | a whole number |  | `probes.one.monitoringWorkers` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` |  | a whole number |  | `probes.one.monitorFetchLimit` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` | How many network devices this probe polls at once. | a whole number |  | `probes.one.networkDevicePollConcurrency` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SNMP_GET_CHUNK_SIZE` | How many SNMP OIDs this probe asks for in one GET. | a whole number |  | `probes.one.snmpGetChunkSize` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED` | What this probe listens for from your network devices. | true or false | `true` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` |  | true or false | `true` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED` |  | true or false | `true` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_ONEUPTIME_URL` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` |  | a whole number of milliseconds |  | `probes.one.syntheticMonitorScriptTimeoutInMs` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` | How many synthetic checks this probe runs at once, and the most memory, in bytes, each check's browser may hold before the probe stops it. | a whole number |  | `probes.one.syntheticMonitorMaxConcurrency` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` |  | a whole number |  | `probes.one.syntheticMonitorMaxProcessTreeRssBytes` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_DISK_BYTES` |  | a whole number |  | `probes.one.syntheticMonitorMaxDiskBytes` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SHM_SIZE` | Size of /dev/shm for this probe's container and browser-runner's (Docker's default is 64MB). | text |  | `probes.one.syntheticMonitorSharedMemorySizeLimit` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` |  | a whole number of milliseconds |  | `probes.one.customCodeMonitorScriptTimeoutInMs` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | The port browser-runner, which runs the browsers of this probe's synthetic monitors, listens on for the probe. | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_1_HTTP_PROXY_URL` |  | text |  | `probes.one.proxy.httpProxyUrl` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_HTTPS_PROXY_URL` |  | text |  | `probes.one.proxy.httpsProxyUrl` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_NO_PROXY` |  | text |  | `probes.one.proxy.noProxy` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_PROXY_URL` |  | text |  | `probes.one.proxy.httpProxyUrl`, `probes.one.proxy.httpsProxyUrl` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE` | Whether this probe holds the results of failed checks of public addresses while it has lost the internet access it had. | true or false | `true` | `probes.one.holdResultsWhenOffline` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED` | Whether this probe checks that it reaches the internet. | true or false | `true` | `probes.one.internetAccessCheckEnabled` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED` | Whether this probe asks a certificate's issuer whether it has revoked the certificate, when a monitor checks an https address. | true or false | `true` | `probes.one.certificateRevocationCheckEnabled` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_SEND_RECENT_LOGS` | Whether this probe sends its recent warnings, errors, connection failures and startup settings with its check-ins, for the Admin Dashboard to show. | true or false | `true` | `probes.one.sendRecentLogs` | npm start / helm upgrade |
| `GLOBAL_PROBE_2_NAME` | A second global probe. | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_DESCRIPTION` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_MONITORING_WORKERS` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_MONITOR_FETCH_LIMIT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` | How many network devices this probe polls at once. | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SNMP_GET_CHUNK_SIZE` | How many SNMP OIDs this probe asks for in one GET. | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SYSLOG_RECEIVER_ENABLED` |  | true or false | `false` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SYSLOG_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_NETFLOW_RECEIVER_ENABLED` |  | true or false | `false` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_NETFLOW_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_IPFIX_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SFLOW_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SNMP_TRAP_RECEIVER_ENABLED` |  | true or false | `false` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SNMP_TRAP_RECEIVER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_ONEUPTIME_URL` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY` | As probe-1's. | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SHM_SIZE` | Size of /dev/shm for this probe's container (Docker's default is 64MB). | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_HTTP_PROXY_URL` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_HTTPS_PROXY_URL` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_NO_PROXY` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_PROXY_URL` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` | Whether probe-2 holds the results of failed checks of public addresses while it has lost the internet access it had. | true or false | `true` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_INTERNET_ACCESS_CHECK_ENABLED` | Whether probe-2 checks that it reaches the internet, by asking google.com and four other well-known sites. | true or false | `true` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_CERTIFICATE_REVOCATION_CHECK_ENABLED` | Whether probe-2 asks a certificate's issuer whether it has revoked the certificate. | true or false | `true` |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_SEND_RECENT_LOGS` | Whether probe-2 sends its recent warnings, errors, connection failures and startup settings with its check-ins. | true or false | `true` |  | npm start / helm upgrade |
| `GLOBAL_RUNNER_KEY` | The bundled global Runner (the global-runner service). | a secret |  | `globalRunner.key` | npm start / helm upgrade |
| `GLOBAL_RUNNER_REPLICAS` |  | a whole number |  | `globalRunner.replicaCount` | npm start / helm upgrade |
| `GLOBAL_RUNNER_CONCURRENCY` |  | a whole number |  | `globalRunner.concurrency` | npm start / helm upgrade |
| `GLOBAL_RUNNER_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY` | Keep Forgejo, Gitea and Git repositories off global Runners, as OneUptime Cloud does, and the GitLab ones GitLab makes no short-lived token for. | true or false | `false` | `globalRunner.codeFixGitHubOnly` | npm start / helm upgrade |
| `PROBE_AUTOSCALER` |  | text |  |  | npm start / helm upgrade |
| `PROBE_AUTOSCALER_MAX_REPLICAS` |  | text |  |  | npm start / helm upgrade |
| `PROBE_DEPLOYED_BY` |  | text |  |  | npm start / helm upgrade |
| `PROBE_HELM_VALUES_PATH` |  | text |  |  | npm start / helm upgrade |
| `PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS` | How long a probe HTTP request may take before OneUptime logs a slow-request warning naming the probe and route. | a whole number of milliseconds, 100 or more | `10000` |  | npm start / helm upgrade |
| `PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS` | How many Test Monitor runs a server hands to the probes at once, about a PostgreSQL connection each. Unset, 2, or 1 where DATABASE_MAX_OPEN_CONNECTIONS is less than 30. | a whole number, 1 or more |  |  | npm start / helm upgrade |
| `PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` | How many of the probes' requests for monitors, for network devices and for their other work a server runs at once, of each kind, about a PostgreSQL connection each. Unset, a fifth of DATABASE_MAX_OPEN_CONNECTIONS. | a whole number, 1 or more |  |  | npm start / helm upgrade |

## Sign-in and sign-up

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `DISABLE_SIGNUP` | Whether a new server starts with its sign-up page closed, so only invited people can create an account. | true or false | `false` | `disableSignup` | its page in the Admin Dashboard: `/admin/settings/authentication` |
| `ONEUPTIME_FIRST_ADMIN_EMAIL` | The admin account, created as OneUptime starts while it has no account yet, so nobody has to open the sign-up link. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_FIRST_ADMIN_PASSWORD` |  | a secret |  |  | npm start / helm upgrade |
| `ONEUPTIME_FIRST_ADMIN_NAME` |  | text |  |  | npm start / helm upgrade |
| `CAPTCHA_ENABLED` | Captcha configuration | true or false | `false` | `captcha.enabled` | npm start / helm upgrade |
| `CAPTCHA_SITE_KEY` |  | text |  | `captcha.siteKey` | npm start / helm upgrade |
| `CAPTCHA_SECRET_KEY` |  | a secret |  | `captcha.secretKey` | npm start / helm upgrade |
| `MICROSOFT_SIGN_IN_CLIENT_ID` | Sign in with Microsoft A multi-tenant Microsoft Entra app registration ("Accounts in any organizational directory and personal Microsoft accounts") that lets... | text |  | `microsoftSignInApp.clientId` | npm start / helm upgrade |
| `MICROSOFT_SIGN_IN_CLIENT_SECRET` |  | a secret |  | `microsoftSignInApp.clientSecret` | npm start / helm upgrade |
| `GOOGLE_SIGN_IN_CLIENT_ID` | Continue with Google A Google OAuth client (type "Web application") that lets people sign up for and sign in to OneUptime with their Google account, Gmail... | text |  | `googleSignInApp.clientId` | npm start / helm upgrade |
| `GOOGLE_SIGN_IN_CLIENT_SECRET` |  | a secret |  | `googleSignInApp.clientSecret` | npm start / helm upgrade |
| `IDENTITY_BACKUP_CODE_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `IDENTITY_BACKUP_CODE_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_BACKUP_CODE_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_DASHBOARD_PRIVATE_USER_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `IDENTITY_DASHBOARD_PRIVATE_USER_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_DASHBOARD_PRIVATE_USER_LOGIN_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_FORM_PRIVATE_USER_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `IDENTITY_FORM_PRIVATE_USER_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_FORM_PRIVATE_USER_LOGIN_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_LOGIN_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_MAGIC_LINK_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_MAGIC_LINK_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_MOBILE_SSO_EXCHANGE_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `300` |  | npm start / helm upgrade |
| `IDENTITY_MOBILE_SSO_EXCHANGE_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_PASSKEY_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `300` |  | npm start / helm upgrade |
| `IDENTITY_PASSKEY_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_REAUTHENTICATION_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `IDENTITY_REAUTHENTICATION_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_REAUTHENTICATION_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_REFRESH_TOKEN_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `300` |  | npm start / helm upgrade |
| `IDENTITY_REFRESH_TOKEN_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_SIGN_UP_INVITATION_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_SIGN_UP_INVITATION_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_SIGN_UP_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `IDENTITY_SIGN_UP_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_SIGN_UP_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_STATUS_PAGE_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `IDENTITY_STATUS_PAGE_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_STATUS_PAGE_LOGIN_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_TWO_FACTOR_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `IDENTITY_TWO_FACTOR_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `IDENTITY_TWO_FACTOR_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `IDENTITY_VERIFICATION_EMAIL_RESEND_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `20` |  | npm start / helm upgrade |
| `IDENTITY_VERIFICATION_EMAIL_RESEND_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW` |  | a whole number, 1 or more | `15` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `45` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW` |  | a whole number, 1 or more | `240` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `480` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `60` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW` |  | a whole number, 1 or more | `600` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `1800` |  | npm start / helm upgrade |
| `PUBLIC_DASHBOARD_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `60` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_ENTERPRISE_LICENSE_PAGE_LINKS_PER_CONTACT` | The Enterprise license page links one email address may be sent in PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS (an hour). | a whole number, 1 or more | `5` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_ENTERPRISE_LICENSE_PAGE_LINKS_PER_IP` | The requests for Enterprise license page links one client address may make in PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS (a quarter of an hour). | a whole number, 1 or more | `20` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_FORM_FOLLOW_UP_INVITES_PER_CONTACT` | The form follow-up invitations one email address may be sent in PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS (an hour). | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_FORM_FOLLOW_UP_INVITES_PER_IP` | The people one client address may add to form follow-up requests in PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS (a quarter of an hour). | a whole number, 1 or more | `60` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_INVITATIONS_PER_CONTACT` | The invitations to teams, private status pages, dashboards and forms every project together may send one address in PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS (an hour). Past it, an invitation is answered that it cannot be sent now. | a whole number, 1 or more | `50` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_INVITATIONS_PER_CONTACT_IN_PROJECT` | The invitations to its teams, private status pages, dashboards and forms one project may send one address in PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS (an hour). | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_MAGIC_LINKS_PER_CONTACT` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_MAGIC_LINKS_PER_IP` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_PASSWORD_RESETS_PER_CONTACT` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_PASSWORD_RESETS_PER_IP` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_PRIVATE_USER_PASSWORD_RESETS_PER_CONTACT` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_PRIVATE_USER_PASSWORD_RESETS_PER_IP` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_SIGN_UP_EMAILS_PER_CONTACT` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_SIGN_UP_EMAILS_PER_IP` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_SSO_SIGN_IN_LINKS_PER_CONTACT` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_SSO_SIGN_IN_LINKS_PER_IP` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_MAGIC_LINKS_PER_CONTACT` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_MAGIC_LINKS_PER_IP` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_MANAGE_LINKS_PER_CONTACT` | The links to manage a status page subscription one contact may be sent in PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS (an hour). | a whole number, 1 or more | `5` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_MANAGE_LINKS_PER_IP` | The requests for the links to manage a status page subscription one client address may make in PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS (a quarter of an hour). | a whole number, 1 or more | `30` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_PASSWORD_RESETS_PER_CONTACT` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_PASSWORD_RESETS_PER_IP` |  | text |  |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_SIGN_UPS_PER_CONTACT` | The status page sign-ups of one contact in PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS (an hour). | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_SIGN_UPS_PER_IP` | The status page sign-ups one client address may make in PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS (a quarter of an hour). | a whole number, 1 or more | `60` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_TEXT_MESSAGES_PER_IP` | The text messages one client address may cause status page sign-ups and management link requests to send in PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS (a quarter of an hour). | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `45` |  | npm start / helm upgrade |
| `STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_PER_STATUS_PAGE_PER_WINDOW` |  | a whole number, 1 or more | `15` |  | npm start / helm upgrade |
| `STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |

## Features and limits

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `DISABLE_AUTOMATIC_INCIDENT_CREATION` | Set to true in an emergency to stop the incidents OneUptime opens by itself: those of monitors, SLOs, alert rules, detection rules, threat intelligence feeds and Data Security. Open ones are still resolved, and incidents that a person, the API, a workflow or a step of a security playbook opens are not stopped. Once it is false again, whatever still holds opens its incident at its next check. | true or false | `false` | `incidents.disableAutomaticCreation` | npm start / helm upgrade |
| `DISABLE_AUTOMATIC_ALERT_CREATION` | Set to true in an emergency to stop the alerts OneUptime opens by itself: those of monitors, SLOs, network sites, detection rules, threat intelligence feeds, Data Security, cloud and OpenStack budgets, commitments and required tags. Open ones are still resolved, and alerts that a person, the API or a workflow opens, and those of the Admin Dashboard's Alert Destinations, are not stopped. Once it is false again, whatever still holds opens its alert at its next check. | true or false | `false` | `alerts.disableAutomaticCreation` | npm start / helm upgrade |
| `DISABLE_TELEMETRY_INGESTION` | When set to true, OneUptime will reject all incoming telemetry ingestion (OpenTelemetry traces / metrics / logs / profiles over HTTP and gRPC, Fluentd logs,... | true or false | `false` | `telemetry.disableIngestion` | npm start / helm upgrade |
| `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` | While Valkey uses more than this percentage of its maxmemory, every project's bulk telemetry is answered 429 with a Retry-After. 0 never refuses it, and without a maxmemory nothing is refused. | a whole number, 0 to 100 | `85` | `telemetry.valkeyMemoryLimitPercent` | npm start / helm upgrade |
| `SERVER_PRODUCTS` | The products every project on this server offers, as the server starts. | text |  | `products.onThisServer` | applies live |
| `HELP_AND_SUPPORT_SUPPORT_EMAIL` | Where this server sends its people for help (Admin Dashboard &gt; Settings &gt; Help and Support), set from here while nothing is saved on that page yet. | text |  | `helpAndSupport.supportEmail` | applies live |
| `HELP_AND_SUPPORT_CHAT` |  | text |  | `helpAndSupport.chat` | applies live |
| `HELP_AND_SUPPORT_REQUEST_DEMO` |  | text |  | `helpAndSupport.requestDemo` | applies live |
| `HELP_AND_SUPPORT_GIVE_FEEDBACK` |  | text |  | `helpAndSupport.giveFeedback` | applies live |
| `HELP_AND_SUPPORT_HELP_LINK` |  | text |  | `helpAndSupport.helpLink` | applies live |
| `HELP_AND_SUPPORT_GITHUB` |  | text |  | `helpAndSupport.gitHub` | applies live |
| `HELP_AND_SUPPORT_MOBILE_APP` |  | text |  | `helpAndSupport.mobileApp` | applies live |
| `HELP_AND_SUPPORT_INVITE_MESSAGE` |  | text |  | `helpAndSupport.inviteMessage` | applies live |
| `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | ClickHouse's disk (Admin Dashboard &gt; OneUptime Health &gt; ClickHouse), set from here once, when the server is new. | true or false |  |  | its page in the Admin Dashboard: `/admin/health/clickhouse` |
| `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` |  | text |  |  | its page in the Admin Dashboard: `/admin/health/clickhouse` |
| `CLICKHOUSE_DATA_PRUNING_ENABLED` |  | true or false |  |  | its page in the Admin Dashboard: `/admin/health/clickhouse` |
| `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` |  | text |  |  | its page in the Admin Dashboard: `/admin/health/clickhouse` |
| `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` |  | text |  |  | its page in the Admin Dashboard: `/admin/health/clickhouse` |
| `DISABLE_ON_CALL_CALENDAR_FEED` | On-call calendar feeds let people subscribe Google Calendar / Outlook / Apple Calendar to their on-call shifts through a secret .ics URL... | true or false | `false` | `onCallCalendarFeed.disabled` | npm start / helm upgrade |
| `ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS` | Rate limits for those feed URLs. | a whole number of seconds, more than 0 | `60` | `onCallCalendarFeed.rateLimit.windowSeconds` | npm start / helm upgrade |
| `ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW` |  | a whole number, more than 0 | `60` | `onCallCalendarFeed.rateLimit.perTokenPerWindow` | npm start / helm upgrade |
| `ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, more than 0 | `3000` | `onCallCalendarFeed.rateLimit.perIpPerWindow` | npm start / helm upgrade |
| `DISABLE_MCP_OAUTH` | OAuth sign-in for the MCP server (`https://<host>/mcp`). | true or false | `false` | `mcpOAuth.disabled` | npm start / helm upgrade |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | An MCP client may identify itself by an https URL that this server fetches to read the client's name and redirect URIs (a Client ID Metadata Document). | true or false | `false` | `mcpOAuth.disableClientIdMetadataDocuments` | npm start / helm upgrade |
| `EXTERNAL_MCP_CONNECT_TIMEOUT_MS` | Outbound timeouts (in milliseconds) when OneUptime AI connects to External MCP servers configured in Project Settings -&gt; AI -&gt; External MCP Servers. | a whole number of milliseconds, 1000 to 300000 | `20000` | `externalMcp.connectTimeoutInMs` | npm start / helm upgrade |
| `EXTERNAL_MCP_LIST_TIMEOUT_MS` |  | a whole number of milliseconds, 1000 to 300000 | `30000` | `externalMcp.listTimeoutInMs` | npm start / helm upgrade |
| `EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS` |  | a whole number of milliseconds, 1000 to 3600000 | `300000` | `externalMcp.toolCallTimeoutInMs` | npm start / helm upgrade |
| `SOURCE_MAP_MAX_MAPS_PER_RELEASE` | Browser source maps, uploaded from CI so exception stack traces show original file names and line numbers instead of minified ones. | a whole number, more than 0 | `1000` | `sourceMaps.maxMapsPerRelease` | npm start / helm upgrade |
| `SOURCE_MAP_MAX_FILES_PER_REQUEST` |  | a whole number, more than 0 | `50` | `sourceMaps.maxFilesPerRequest` | npm start / helm upgrade |
| `SOURCE_MAP_MAX_FILE_SIZE_BYTES` |  | a whole number, more than 0 | `52428800` | `sourceMaps.maxFileSizeBytes` | npm start / helm upgrade |
| `SOURCE_MAP_MAX_BYTES_PER_RESOLVE` |  | a whole number, more than 0 | `536870912` | `sourceMaps.maxBytesPerResolve` | npm start / helm upgrade |
| `SOURCE_MAP_RETENTION_DAYS` |  | a whole number of days, more than 0 | `90` | `sourceMaps.retentionDays` | npm start / helm upgrade |
| `REQUEST_BODY_MAX_BYTES` | Request bodies. | a whole number, more than 0 | `1048576` | extraEnv | npm start / helm upgrade |
| `REQUEST_BODY_MAX_JSON_VALUES` |  | a whole number, more than 0 | `100000` | extraEnv | npm start / helm upgrade |
| `WORKFLOW_SCRIPT_TIMEOUT_IN_MS` | This is the timeout for the workflow script in milliseconds. | a whole number of milliseconds, 1 or more | `5000` | `script.workflowScriptTimeoutInMs` | npm start / helm upgrade |
| `WORKFLOW_TIMEOUT_IN_MS` | How long do we wait for entire workflow to complete. | a whole number of milliseconds, 1 or more | `120000` | `script.workflowTimeoutInMs` | npm start / helm upgrade |
| `CEPH_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `CLOUD_APP_RETENTION_DAYS` |  | text |  |  | npm start / helm upgrade |
| `CLOUD_INSTANCE_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS` |  | text |  |  | npm start / helm upgrade |
| `CLOUD_RESOURCE_AUTO_CREATE_BUDGET` |  | text |  |  | npm start / helm upgrade |
| `DOCKER_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `DOCKER_SWARM_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `FORM_CNAME_RECORD` |  | text |  |  | npm start / helm upgrade |
| `FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `FORM_RATE_LIMIT_PER_IP_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `FORM_RATE_LIMIT_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_RATE_LIMIT_PER_IP_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_RATE_LIMIT_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW` |  | text |  |  | npm start / helm upgrade |
| `INCIDENT_FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS` |  | text |  |  | npm start / helm upgrade |
| `IOT_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `K8S_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `MCP_ALLOW_DESTRUCTIVE` | Whether an agent may remove a store's owners through the MCP server, which deletes them. | true or false | `true` |  | npm start / helm upgrade |
| `MCP_READ_ONLY` | Leaves only the tools that change nothing in the MCP server. | true or false | `false` |  | npm start / helm upgrade |
| `MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `3000` |  | npm start / helm upgrade |
| `MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW` |  | a whole number, 1 or more | `1500` |  | npm start / helm upgrade |
| `MCP_REQUEST_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `MESSAGE_QUEUE_AUTO_ARCHIVE_DAYS` |  | text |  |  | npm start / helm upgrade |
| `MESSAGE_QUEUE_AUTO_CREATE_BUDGET` | The message queues the spans and the brokers' metrics a project sends may add on their own; queues added by hand and archived ones do not count. 0 adds none. | a whole number, 0 or more | `500` |  | npm start / helm upgrade |
| `MESSAGE_QUEUE_MIN_SPANS` | The spans a destination needs in one window before they add a message queue for it on their own. | a whole number, 1 or more | `3` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_CHANNEL_PER_WINDOW` |  | a whole number, 1 or more | `5` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_USER_PER_WINDOW` |  | a whole number, 1 or more | `20` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES` |  | a whole number of minutes, 1 or more | `15` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_MAX_ATTEMPTS` |  | a whole number, 1 or more | `5` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `150` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_ITEM_PER_WINDOW` |  | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_USER_PER_WINDOW` |  | a whole number, 1 or more | `50` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS` |  | a whole number of seconds, 1 or more | `60` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_IP_PER_WINDOW` |  | a whole number, 1 or more | `45` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_ITEM_PER_WINDOW` |  | a whole number, 1 or more | `5` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_USER_PER_WINDOW` |  | a whole number, 1 or more | `15` |  | npm start / helm upgrade |
| `NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_WINDOW_SECONDS` |  | a whole number of seconds, 1 or more | `900` |  | npm start / helm upgrade |
| `OPENSTACK_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `PODMAN_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `PVE_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `PVE_NATIVE_NODE_SILENCE_DETECTION` |  | text |  |  | npm start / helm upgrade |
| `PVE_SILENT_NODE_RETENTION_HOURS` |  | text |  |  | npm start / helm upgrade |
| `SERVERLESS_INSTANCE_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `STORAGE_ARRAY_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `VMWARE_INVENTORY_STALE_MINUTES` |  | text |  |  | npm start / helm upgrade |
| `XCP_NG_INVENTORY_STALE_MINUTES` | How long an XCP-ng pool's inventory is kept after the pool was last read, in minutes. | a number, 5 or more | `15` |  | npm start / helm upgrade |

## Network safety

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `ALLOW_PRIVATE_NETWORK_WEBHOOKS` | Outbound Webhook Egress Policy (self-hosted) By default OneUptime refuses to send any workflow request, project webhook, on-call user webhook or sandboxed... | true or false, exactly as written | `false` | `webhooks.allowPrivateNetwork` | npm start / helm upgrade |
| `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | Comma-separated hosts and CIDRs that are allowed regardless of range — hostnames ("mattermost.internal"), wildcards ("\*.svc.cluster.local"), IPs and CIDRs... | text |  | `webhooks.privateNetworkAllowlist` | npm start / helm upgrade |
| `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` | Outbound Connection Egress Policy (everything that is not a webhook) External data sources (security event connections such as Splunk, threat intel feeds),... | true or false | `false` | `outboundConnections.blockPrivateNetwork` | npm start / helm upgrade |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | Whether API, Website, External Status Page, Custom JavaScript Code and Synthetic MONITORS may reach private network addresses (RFC-1918, CGNAT, IPv6... | true or false, exactly as written |  | `probes.one.allowPrivateNetworkMonitors` | npm start / helm upgrade |
| `IP_WHITELIST` |  | text |  |  | npm start / helm upgrade |

## Certificates from another ACME server, or over DNS

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `ACME_DIRECTORY_URL` | The directory of the ACME server OneUptime orders certificates from, HOST's and the custom domains': Let's Encrypt's when empty. | an address | `https://acme-v02.api.letsencrypt.org/directory` | `ssl.acme.directoryUrl` | npm start / helm upgrade |
| `ACME_EAB_KID` | The key ID of the external account binding the ACME server asks for, as it gives it. | text |  | `ssl.acme.externalAccountBinding.keyId` | npm start / helm upgrade |
| `ACME_EAB_HMAC_KEY` | The HMAC key of that external account binding, as the ACME server gives it. | a secret |  | `ssl.acme.externalAccountBinding.hmacKey` | npm start / helm upgrade |
| `ACME_DNS_PROVIDER` | Proves HOST's name to the ACME server with a TXT record that OneUptime adds through this DNS provider's API (DNS-01), so port 80 can stay closed: cloudflare or route53. Empty: on port 80 (HTTP-01). | cloudflare or route53 |  | `ssl.acme.dns01.provider` | npm start / helm upgrade |
| `ACME_DNS_CLOUDFLARE_API_TOKEN` | ACME_DNS_PROVIDER=cloudflare: a Cloudflare API token with Zone &gt; Zone &gt; Read and Zone &gt; DNS &gt; Edit for HOST's zone. | a secret |  | `ssl.acme.dns01.cloudflare.apiToken` | npm start / helm upgrade |
| `ACME_DNS_ROUTE53_ACCESS_KEY_ID` | ACME_DNS_PROVIDER=route53: the access key of an IAM user or role that may list hosted zones, change record sets and read changes (route53:ListHostedZonesByName, route53:ChangeResourceRecordSets, route53:GetChange). Empty: the server's own AWS credentials, such as its IAM role. | a secret |  | `ssl.acme.dns01.route53.accessKeyId` | npm start / helm upgrade |
| `ACME_DNS_ROUTE53_SECRET_ACCESS_KEY` | The secret of ACME_DNS_ROUTE53_ACCESS_KEY_ID. | a secret |  | `ssl.acme.dns01.route53.secretAccessKey` | npm start / helm upgrade |
| `ACME_DNS_ROUTE53_HOSTED_ZONE_ID` | The ID of the public hosted zone that holds HOST. Empty: the one whose name HOST ends with. | text |  | `ssl.acme.dns01.route53.hostedZoneId` | npm start / helm upgrade |

## Malware scanning of uploaded files

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `CLAMAV_HOST` | OneUptime can scan every file people send it with ClamAV before it is stored. | text |  |  | npm start / helm upgrade |
| `CLAMAV_PORT` |  | a whole number, 1 to 65535 | `3310` | `clamav.port` | npm start / helm upgrade |
| `CLAMAV_PRIVATE_MIRROR` | Internal ClamAV CVD signature mirror URL or hostname for the bundled ClamAV container (writes PrivateMirror and ScriptedUpdates no into freshclam.conf, with zero references to database.clamav.net). | a secret |  | `clamav.privateMirror` | npm start / helm upgrade |
| `CLAMAV_DISABLE_FRESHCLAM` | Disable freshclam in the bundled ClamAV container (CLAMAV_NO_FRESHCLAMD=true) for strictly offline environments with preloaded signature files. | true or false | `false` | `clamav.disableFreshclam` | npm start / helm upgrade |

## Push notifications

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `VAPID_PUBLIC_KEY` | VAPID keys for Web Push Notifications. | text |  | `vapid.publicKey` | npm start / helm upgrade |
| `VAPID_PRIVATE_KEY` |  | a secret |  | `vapid.privateKey` | npm start / helm upgrade |
| `VAPID_SUBJECT` | Where the browsers' push services can reach you: an https:// address, or mailto: and an email address. Empty means https:// and HOST. | text |  | `vapid.subject` | npm start / helm upgrade |
| `EXPO_ACCESS_TOKEN` | Expo access token for sending mobile push notifications directly via Expo SDK. | a secret |  | `expo.accessToken` | npm start / helm upgrade |
| `PUSH_NOTIFICATION_RELAY_URL` | Push notification relay URL for self-hosted instances without Expo credentials. | text | `https://oneuptime.com/api/notification/push-relay/send` | `pushNotification.relayUrl` | npm start / helm upgrade |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | Whether this server relays mobile push notifications for other OneUptime servers (/api/notification/push-relay), sending what they ask with its... | true or false, exactly as written |  | `pushNotification.relayServerEnabled` | npm start / helm upgrade |
| `VAPID_PRIVATE_KEY_FILE` |  | text |  |  | npm start / helm upgrade |

## SMS and calls: the server's Twilio account

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | The Twilio account this server sends SMS and makes calls with, for projects that have none of their own, set here instead of in the Admin Dashboard (Settings... | text |  | `twilio.accountSid` | npm start / helm upgrade |
| `GLOBAL_TWILIO_AUTH_TOKEN` |  | a secret |  | `twilio.authToken` | npm start / helm upgrade |
| `GLOBAL_TWILIO_USED_FOR` |  | text |  | `twilio.usedFor` | npm start / helm upgrade |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | The number calls go out from, with its country code. | text |  | `twilio.primaryPhoneNumber` | npm start / helm upgrade |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | More numbers, comma-separated (+441234567890,+461234567890). | text |  | `twilio.secondaryPhoneNumbers` | npm start / helm upgrade |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | The numbers every SMS goes out from, comma-separated, for phone numbers that can only make calls. | text |  | `twilio.smsPhoneNumbers` | npm start / helm upgrade |
| `GLOBAL_TWILIO_CALL_VOICE` | The voice the server's calls speak with, with GLOBAL_TWILIO_ACCOUNT_SID or without it. | text |  | `twilio.callVoice` | npm start / helm upgrade |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | Whether each project chooses the voice of its own calls through this account, with GLOBAL_TWILIO_ACCOUNT_SID or without it. | true or false |  | `twilio.letProjectsChooseCallVoice` | npm start / helm upgrade |
| `GLOBAL_SMS_PROVIDER` | Override the server's SMS provider independently of calls (mix-and-match). | text |  | `smsProvider.provider` | npm start / helm upgrade |
| `GLOBAL_SMS_PROVIDER_CONFIG_JSON` | Non-secret JSON configuration object for GLOBAL_SMS_PROVIDER (for example `{"host":"smsc.internal","port":2775,"fromNumber":"+14155550100"}`). | text |  | `smsProvider.configJson` | npm start / helm upgrade |
| `GLOBAL_SMS_PROVIDER_SECRETS_JSON` | Secret JSON credentials object for GLOBAL_SMS_PROVIDER (for example `{"systemId":"oneuptime","password":"..."}`). | a secret |  | `smsProvider.secretsJson` | npm start / helm upgrade |
| `GLOBAL_CALL_PROVIDER` | Override the server's voice call provider independently of SMS (mix-and-match). | text |  | `callProvider.provider` | npm start / helm upgrade |
| `GLOBAL_CALL_PROVIDER_CONFIG_JSON` | Non-secret JSON configuration object for GLOBAL_CALL_PROVIDER (for example `{"gatewayUrl":"http://sip-voice-gateway:3500","fromNumber":"+14155550100"}`). | text |  | `callProvider.configJson` | npm start / helm upgrade |
| `GLOBAL_CALL_PROVIDER_SECRETS_JSON` | Secret JSON credentials object for GLOBAL_CALL_PROVIDER (for example `{"sharedSecret":"..."}`). | a secret |  | `callProvider.secretsJson` | npm start / helm upgrade |
| `GLOBAL_TWILIO_AUTH_TOKEN_FILE` |  | text |  |  | npm start / helm upgrade |
| `TWILIO_ACCOUNT_SID` | The Twilio account a new server sends SMS and makes calls with. | text |  |  | its page in the Admin Dashboard: `/admin/settings/call-and-sms` |
| `TWILIO_AUTH_TOKEN` | The auth token of a new server's Twilio account. | a secret |  |  | its page in the Admin Dashboard: `/admin/settings/call-and-sms` |
| `TWILIO_CA_BUNDLE` |  | text |  |  | npm start / helm upgrade |
| `TWILIO_PHONE_NUMBER` | The number a new server's SMS and calls come from. | text |  |  | its page in the Admin Dashboard: `/admin/settings/call-and-sms` |

## Email: the server's own email settings

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | How this server sends its own email, set here instead of in the Admin Dashboard (Settings &gt; Notifications &gt; Emails). | text |  | `email.serverType` | npm start / helm upgrade |
| `GLOBAL_EMAIL_FROM_EMAIL` | The address every email comes from, such as alerts@example.com. | text |  | `email.fromEmail` | npm start / helm upgrade |
| `GLOBAL_EMAIL_FROM_NAME` | The name every email comes from. | text |  | `email.fromName` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` |  | text |  | `email.smtp.transport` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_HOST` | The mail server, such as smtp.example.com, and its port, such as 587. | text |  | `email.smtp.host` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_PORT` |  | a whole number |  | `email.smtp.port` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` |  | true or false |  | `email.smtp.requireTls` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` |  | text |  | `email.smtp.authType` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_USERNAME` |  | a secret |  | `email.smtp.username` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_PASSWORD` |  | a secret |  | `email.smtp.password` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | The OAuth app, for oauth or microsoft-graph. | text |  | `email.smtp.oauth.providerType` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` |  | a secret |  | `email.smtp.oauth.clientId` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` |  | a secret |  | `email.smtp.oauth.clientSecret` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | Such as `https://login.microsoftonline.com/<tenant>/oauth2/v2.0/token`. | text |  | `email.smtp.oauth.tokenUrl` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | Such as https://outlook.office365.com/.default. | text |  | `email.smtp.oauth.scope` | npm start / helm upgrade |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` |  | a secret |  | `email.sendgrid.apiKey` | npm start / helm upgrade |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` |  | text |  | `email.amazonSes.authenticationType` | npm start / helm upgrade |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` |  | a secret |  | `email.amazonSes.accessKeyId` | npm start / helm upgrade |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` |  | a secret |  | `email.amazonSes.secretAccessKey` | npm start / helm upgrade |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | The Region your sender is verified in, such as us-east-1. | text |  | `email.amazonSes.region` | npm start / helm upgrade |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` |  | a secret |  | `email.mailgun.apiKey` | npm start / helm upgrade |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` |  | text |  | `email.mailgun.domain` | npm start / helm upgrade |
| `GLOBAL_EMAIL_MAILGUN_REGION` |  | text |  | `email.mailgun.region` | npm start / helm upgrade |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` |  | a secret |  | `email.postmark.serverToken` | npm start / helm upgrade |
| `GLOBAL_EMAIL_RESEND_API_KEY` |  | a secret |  | `email.resend.apiKey` | npm start / helm upgrade |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY_FILE` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_EMAIL_MAILGUN_API_KEY_FILE` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN_FILE` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_EMAIL_RESEND_API_KEY_FILE` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_EMAIL_SENDGRID_API_KEY_FILE` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET_FILE` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_EMAIL_SMTP_PASSWORD_FILE` |  | text |  |  | npm start / helm upgrade |
| `MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG` | The requests to a mail service's API (Amazon SES, SendGrid, Postmark, Mailgun, Resend, Microsoft Graph) one mail configuration has in flight at once in a server process. | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `SENDGRID_API_KEY` | The SendGrid API key a new server sends its own email with. | a secret |  |  | its page in the Admin Dashboard: `/admin/settings/smtp` |
| `SMTP_EMAIL` | The address a new server's own email comes from, when SMTP_FROM_EMAIL is not set. | text |  |  | its page in the Admin Dashboard: `/admin/settings/smtp` |
| `SMTP_FROM_EMAIL` | The address a new server's own email comes from. | text |  |  | its page in the Admin Dashboard: `/admin/settings/smtp` |
| `SMTP_FROM_NAME` | The name a new server's own email comes from. | text |  |  | its page in the Admin Dashboard: `/admin/settings/smtp` |
| `SMTP_HOST` | The mail server a new server sends its own email through. | text |  |  | its page in the Admin Dashboard: `/admin/settings/smtp` |
| `SMTP_IS_SECURE` | Whether a new server sends its own email over an encrypted connection only. | true or false | `false` |  | its page in the Admin Dashboard: `/admin/settings/smtp` |
| `SMTP_PASSWORD` | The password a new server signs in to its mail server with. | a secret |  |  | its page in the Admin Dashboard: `/admin/settings/smtp` |
| `SMTP_PORT` | The port of a new server's mail server. | text |  |  | its page in the Admin Dashboard: `/admin/settings/smtp` |
| `SMTP_USERNAME` | The user name a new server signs in to its mail server with. | a secret |  |  | its page in the Admin Dashboard: `/admin/settings/smtp` |

## Performance and ingest

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `TELEMETRY_CONCURRENCY` | Concurrency settings Max number of telemetry jobs processed concurrently by OpenTelemetry Ingest worker | a whole number, 1 or more | `100` | `app.telemetryConcurrency`, `worker.telemetryConcurrency` | npm start / helm upgrade |
| `INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR` | Incoming Request monitors whose criteria group by a payload field evaluate every request they receive, in order. | a whole number, 10 to 100000 | `1000` | `incomingRequests.maxPendingRequestsPerMonitor` | npm start / helm upgrade |
| `INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR` |  | a whole number, 1 to 512 | `16` | `incomingRequests.maxPendingMegabytesPerMonitor` | npm start / helm upgrade |
| `INCOMING_REQUEST_MAX_REQUESTS_PER_JOB` |  | a whole number, 1 to 1000 | `100` | `incomingRequests.maxRequestsPerJob` | npm start / helm upgrade |
| `NETWORK_DEVICE_POLL_FETCH_LIMIT` | The most NetworkDevices one probe is handed per fetch. | a whole number, 1 or more | `250` | `app.networkDevicePollFetchLimit` | npm start / helm upgrade |
| `TELEMETRY_FANIN_MAX_BATCH_ROWS` | Fan-in telemetry writer (per container). | a whole number, 1 or more | `100000` | `app.telemetryFanInMaxBatchRows`, `worker.telemetryFanInMaxBatchRows`, `telemetryWriter.telemetryFanInMaxBatchRows` | npm start / helm upgrade |
| `TELEMETRY_FANIN_MAX_WAIT_MS` | Longest a buffered row waits (in ms) before its table is flushed anyway. | a whole number of milliseconds, 1 or more | `5000` | `app.telemetryFanInMaxWaitMs`, `worker.telemetryFanInMaxWaitMs`, `telemetryWriter.telemetryFanInMaxWaitMs` | npm start / helm upgrade |
| `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` | Max simultaneous ClickHouse INSERTs per container. | a whole number, 1 to 64 | `4` | `app.telemetryFanInMaxConcurrentInserts`, `worker.telemetryFanInMaxConcurrentInserts`, `telemetryWriter.telemetryFanInMaxConcurrentInserts` | npm start / helm upgrade |
| `TELEMETRY_FANIN_RETRY_BASE_DELAY_MS` |  | a whole number of milliseconds, 1 or more | `250` | `app.telemetryFanInRetryBaseDelayMs`, `worker.telemetryFanInRetryBaseDelayMs`, `telemetryWriter.telemetryFanInRetryBaseDelayMs` | npm start / helm upgrade |
| `TELEMETRY_FANIN_RETRY_MAX_DELAY_MS` |  | a whole number of milliseconds, 1 or more | `10000` | `app.telemetryFanInRetryMaxDelayMs`, `worker.telemetryFanInRetryMaxDelayMs`, `telemetryWriter.telemetryFanInRetryMaxDelayMs` | npm start / helm upgrade |
| `TELEMETRY_WAL_DIR` | The directory where each container keeps the telemetry it has accepted and not yet written to ClickHouse (its write-ahead log), each in a directory of its own there; one that starts writes what those no running container holds to ClickHouse. Docker Compose mounts its telemetry-wal volume there, and the Helm chart the volume telemetryWal.volume asks for. Empty: /var/lib/oneuptime/telemetry-wal on Docker Compose, and oneuptime-telemetry-wal in the system's temporary directory elsewhere. A container that cannot write there keeps up to 24 MiB of it in memory, and says so in its log. | text |  | extraEnv | npm start / helm upgrade |
| `TELEMETRY_WAIT_FOR_ASYNC_INSERT` | Ack mode for telemetry ClickHouse inserts, and for every other analytics row OneUptime creates (incident and alert metrics, API creates). | true or false | `true` | `telemetryWaitForAsyncInsert` | npm start / helm upgrade |
| `TELEMETRY_WRITER_URL` | Dedicated telemetry-writer tier (advanced. | an address |  |  | npm start / helm upgrade |
| `TELEMETRY_WRITER_REQUEST_TIMEOUT_MS` | How long a shipped insert may take end-to-end. | a whole number of milliseconds, 1 or more | `90000` | extraEnv | npm start / helm upgrade |
| `TELEMETRY_WRITER_MAX_BODY_BYTES` | Split shipped batches of more than this many bytes of rows (stay under the 50 MB a writer reads at once). | a whole number, 1 or more | `30000000` | extraEnv | npm start / helm upgrade |
| `TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS` | Writer-side admission cap. | a whole number, 1 or more | `100` | `telemetryWriter.maxInflightRequests` | npm start / helm upgrade |
| `SESSION_REPLAY_INGEST_ENABLED` | Session replay ingest. | true or false | `true` | extraEnv | npm start / helm upgrade |
| `SESSION_REPLAY_ENABLED_BY_DEFAULT` | Whether this deployment offers session replay at all. | true or false | `false` | extraEnv | npm start / helm upgrade |
| `SESSION_REPLAY_DEBUG` | Ask every browser recorder this deployment serves to print its decisions to the console. | true or false | `false` | extraEnv | npm start / helm upgrade |
| `SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE` | Per-project chunk ceiling per minute, counted in Valkey so it holds across every app pod. | a whole number, 1 or more | `20000` | extraEnv | npm start / helm upgrade |
| `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` | Per-project daily byte budget (default 1 GiB). | a whole number, 1 or more | `1073741824` | extraEnv | npm start / helm upgrade |
| `SESSION_REPLAY_TRUSTED_GEO_HEADER` | The ONE request header whose country code replay ingest is allowed to trust, lowercased (cf-ipcountry behind Cloudflare, x-vercel-ip-country behind Vercel). | text |  | extraEnv | npm start / helm upgrade |
| `MQTT_INGEST_ENABLED` | MQTT ingest for IoT devices. | true or false | `true` | extraEnv | npm start / helm upgrade |
| `MQTT_INGEST_PORT` |  | a whole number, 1 to 65535 | `1883` |  | npm start / helm upgrade |
| `WORKER_CONCURRENCY` | Max number of jobs processed concurrently by Worker service | a whole number, 1 or more | `100` | `app.workerConcurrency`, `worker.workerConcurrency` | npm start / helm upgrade |
| `AI_INVESTIGATION_CONCURRENCY` | Max number of AI investigations one server runs at once. | a whole number, 1 or more | `10` | `app.aiInvestigationConcurrency`, `worker.aiInvestigationConcurrency` | npm start / helm upgrade |
| `RECORD_CREATED_FOLLOW_UP_CONCURRENCY` | Max number of new incidents' and alerts' follow-up jobs one server runs at once. | a whole number, 1 or more | `20` | extraEnv | npm start / helm upgrade |
| `AUDIT_LOG_WRITE_CONCURRENCY` | Max number of audit log jobs one server stores at once (Enterprise Edition). | a whole number, 1 or more | `50` | extraEnv | npm start / helm upgrade |
| `AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT` | Percent of completed incident and alert investigations that keep a recording of what they saw (the context they started from, and every tool result), so... | a whole number, 0 to 100 | `0` | extraEnv | npm start / helm upgrade |
| `DISABLE_QUEUE_WORKERS` | Role split (advanced, mainly for Kubernetes). | true or false | `false` |  | npm start / helm upgrade |
| `WORKER_QUEUES` | The queues the app and worker containers take jobs from, separated by commas (#12914). | text |  |  | npm start / helm upgrade |
| `WORKER_REPLICAS` | The tiers of the scale overlay (docker-compose.scale.yml). | text |  |  | npm start / helm upgrade |
| `WORKER_PORT` |  | text |  |  | npm start / helm upgrade |
| `WORKER_APP_ROLE` |  | text |  |  | npm start / helm upgrade |
| `TELEMETRY_WRITER_REPLICAS` |  | text |  |  | npm start / helm upgrade |
| `TELEMETRY_WRITER_PORT` |  | text |  |  | npm start / helm upgrade |
| `TELEMETRY_WRITER_APP_ROLE` |  | text |  |  | npm start / helm upgrade |
| `CRITICAL_WORKER_REPLICAS` |  | text |  |  | npm start / helm upgrade |
| `CRITICAL_WORKER_PORT` |  | text |  |  | npm start / helm upgrade |
| `RECEIVES_INGRESS_TRAFFIC` | Whether ingress traffic - agents, collectors, probes, heartbeat senders - reaches this process. | true or false | `true` |  | npm start / helm upgrade |
| `CACHE_GENERATIONS_PUBSUB_ENABLED` |  | true or false | `true` |  | npm start / helm upgrade |
| `CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS` | How long a server process keeps a cache generation read from Valkey while subscribed to Pub/Sub generation bump announcements. | a whole number of milliseconds, 100 or more | `30000` |  | npm start / helm upgrade |
| `CACHE_GENERATIONS_SHARED_READ_TTL_MS` | How long a server process goes by a cache generation it read from Valkey before it reads it again: how soon it sees a change another process made to an ingestion key or an API key's permissions. | a whole number of milliseconds, 100 or more | `1000` |  | npm start / helm upgrade |
| `COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE` | How many Prometheus- and Loki-compatible queries one project may send a minute, to each API; it may send ten times as many requests. A query over it is answered 429 until the minute ends. | a whole number, 1 or more | `1200` |  | npm start / helm upgrade |
| `GRPC_MAX_CONCURRENT_STREAMS` | The HTTP/2 streams one OTLP/gRPC connection may have open at once. | a whole number, 1 or more | `256` |  | npm start / helm upgrade |
| `INCOMING_REQUEST_INGEST_COALESCE_ENABLED` |  | true or false | `true` |  | npm start / helm upgrade |
| `INGEST_SNAPSHOT_THROTTLE_MS` |  | text |  |  | npm start / helm upgrade |
| `MONITOR_INGEST_CONCURRENCY` |  | a whole number, 1 or more | `100` |  | npm start / helm upgrade |
| `MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS` | How often identical steady-state probe responses rewrite MonitorProbe.lastMonitoringLog in PostgreSQL while compact verdict caching is active; 0 writes every check. | a whole number, 0 or more | `180` |  | npm start / helm upgrade |
| `MONITOR_SWEEP_INLINE_ONLY` |  | true or false | `false` |  | npm start / helm upgrade |
| `MQTT_MAX_CONNECTIONS` |  | a whole number, 1 or more | `5000` |  | npm start / helm upgrade |
| `PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS` | How long a product analytics batch id is remembered, so a batch a recorder sends again in that time is stored once. | a whole number of seconds, 1 or more | `600` |  | npm start / helm upgrade |
| `RECORDING_RULE_CONCURRENCY` | How many telemetry recording rules the worker computes concurrently per minute. | a whole number, 1 or more | `8` |  | npm start / helm upgrade |
| `RUNBOOK_CONCURRENCY` |  | a whole number, 1 or more | `25` |  | npm start / helm upgrade |
| `SLO_EVALUATION_CONCURRENCY` | How many due SLOs the worker evaluates concurrently. | a whole number, 1 or more | `10` |  | npm start / helm upgrade |
| `SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT` | How many subscriber notifications of one project a status page subscriber job may send concurrently, leaving room for other projects. | a whole number, 1 or more | `2` |  | npm start / helm upgrade |
| `SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY` |  | text |  |  | npm start / helm upgrade |
| `TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS` |  | a whole number of milliseconds, 1 or more | `1000` |  | npm start / helm upgrade |
| `TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES` |  | a whole number, 1 or more | `104857600` |  | npm start / helm upgrade |
| `TELEMETRY_DECODE_MAX_INFLIGHT_BYTES` | How many bytes the telemetry requests that one pod reads at the same time may take in memory, with the records in them. A request that does not fit waits its turn. | a whole number, 1 or more | `268435456` |  | npm start / helm upgrade |
| `TELEMETRY_FANIN_MAX_BATCH_BYTES` | Estimated byte ceiling per ClickHouse fan-in batch, paired with TELEMETRY_FANIN_MAX_BATCH_ROWS. | a whole number, 1 or more | `33554432` | `app.telemetryFanInMaxBatchBytes`, `worker.telemetryFanInMaxBatchBytes`, `telemetryWriter.telemetryFanInMaxBatchBytes` | npm start / helm upgrade |
| `TELEMETRY_FANIN_MAX_PENDING_BYTES` | Estimated byte cap for buffered and in-flight fan-in rows per container: ingestion waits once it is reached. | a whole number, 1 or more | `134217728` | `app.telemetryFanInMaxPendingBytes`, `worker.telemetryFanInMaxPendingBytes`, `telemetryWriter.telemetryFanInMaxPendingBytes` | npm start / helm upgrade |
| `TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED` |  | true or false | `true` |  | npm start / helm upgrade |
| `TELEMETRY_MAX_AGE_DAYS` | How many days back telemetry is stored under its own time. Older metrics are left out. Older logs, spans and profiles are stored as of their arrival, their own time in the attribute oneuptime.original_time, and count as today's for charts and monitors. So raise it before you send an older history, and only while you do: ClickHouse keeps each day of a table in files of its own. | a whole number, 1 to 3650 | `400` |  | npm start / helm upgrade |
| `TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT` | Inserts into the metric table wait until ClickHouse has delivered them to every shard (distributed_foreground_insert), so a read right after sees them. | true or false | `false` |  | npm start / helm upgrade |
| `TELEMETRY_MONITOR_EVALUATION_CONCURRENCY` | How many checks of monitors over telemetry a server runs at once. A quarter of them is kept for projects that run few at the moment. | a whole number, 1 or more | `25` |  | npm start / helm upgrade |
| `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` | How many megabytes of memory one check of a monitor over telemetry may take. A monitor whose queries find more is not judged: its log says so, and its owners are told after an hour. | a whole number, 16 to 65536 | `384` |  | npm start / helm upgrade |
| `TELEMETRY_MONITOR_EVALUATION_SHARED_MEGABYTES` | How many megabytes of memory the checks of monitors over telemetry share on a server, beside the 4 that each has of its own. Those of one project leave at least half of it to the others. A check that finds too little left is tried again every few seconds. | a whole number, 16 to 65536 | `256` |  | npm start / helm upgrade |
| `TELEMETRY_WRITER_COMPRESS` | Whether the batches sent to TELEMETRY_WRITER_URL are gzipped. | true or false | `true` |  | npm start / helm upgrade |
| `TELEMETRY_WRITER_MAX_INFLIGHT_BYTES` | The bytes of insert requests a telemetry writer holds at once, as their headers tell them, before it refuses more with 429. | a whole number, 1 or more | `268435456` |  | npm start / helm upgrade |
| `TELEMETRY_WRITER_NDJSON` | Whether the rows sent to TELEMETRY_WRITER_URL go as NDJSON, which the writer hands on as it came, or (false) in one JSON object, as releases before 18.4.0 read them. | true or false | `true` |  | npm start / helm upgrade |
| `TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT` | TELEMETRY_WAIT_FOR_ASYNC_INSERT for the telemetry writer's own inserts. Unset, that one decides for them too. | true or false |  |  | npm start / helm upgrade |
| `WORKER_CRITICAL_CONCURRENCY` |  | a whole number, 1 or more | `50` |  | npm start / helm upgrade |
| `WORKER_CRON_STAGGER_ENABLED` | Whether the workers spread their scheduled jobs over each minute, rather than start them all at its first second. | true or false | `true` |  | npm start / helm upgrade |
| `WORKER_NOTIFICATIONS_CONCURRENCY` |  | a whole number, 1 or more | `50` |  | npm start / helm upgrade |
| `WORKFLOW_CONCURRENCY` |  | a whole number, 1 or more | `100` |  | npm start / helm upgrade |
| `WORKFLOW_MAX_LOG_CHARS` | The characters of a workflow run's log that are kept: its start and its end, with what is left out between them. | a whole number, 1024 or more | `524288` |  | npm start / helm upgrade |
| `WORKFLOW_MAX_RESUME_DATA_BYTES` | What a sleeping workflow run may keep to resume, in bytes: a run whose state is larger fails instead of sleeping. | a whole number, 1024 or more | `1048576` |  | npm start / helm upgrade |
| `WORKFLOW_QUOTA_CACHE_TTL_SECONDS` | How long each project's rolling 30-day workflow run count is cached in Valkey; 0 counts in PostgreSQL on every run. | a whole number, 0 or more | `300` |  | npm start / helm upgrade |

## OneUptime's own logs, telemetry and debugging

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `LOG_LEVEL` | How much each OneUptime service logs. | DEBUG, INFO, WARN, ERROR or OFF | `INFO` | `logLevel` | npm start / helm upgrade |
| `APP_LOG_LEVEL` | One service's own level instead of LOG_LEVEL, as the Helm chart's app.logLevel and the like. | DEBUG, INFO, WARN, ERROR or OFF |  | `app.logLevel` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_LOG_LEVEL` |  | DEBUG, INFO, WARN, ERROR or OFF |  | `probes.one.logLevel` | npm start / helm upgrade |
| `GLOBAL_PROBE_2_LOG_LEVEL` |  | DEBUG, INFO, WARN, ERROR or OFF |  |  | npm start / helm upgrade |
| `GLOBAL_RUNNER_LOG_LEVEL` |  | DEBUG, INFO, WARN, ERROR or OFF |  | `globalRunner.logLevel` | npm start / helm upgrade |
| `WORKER_LOG_LEVEL` |  | DEBUG, INFO, WARN, ERROR or OFF |  | `worker.logLevel` | npm start / helm upgrade |
| `TELEMETRY_WRITER_LOG_LEVEL` |  | DEBUG, INFO, WARN, ERROR or OFF |  | `telemetryWriter.logLevel` | npm start / helm upgrade |
| `CRITICAL_WORKER_LOG_LEVEL` | And docker-compose.scale.yml's critical workers' (#12914). | DEBUG, INFO, WARN, ERROR or OFF |  | `criticalWorker.logLevel` | npm start / helm upgrade |
| `LOG_FORMAT` | What each line OneUptime logs looks like: text or json. | text or json | `text` | `logFormat` | npm start / helm upgrade |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | Server-side OpenTelemetry exporter configuration. | text |  | `openTelemetryExporter.endpoint` | npm start / helm upgrade |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | You can set the env var to "x-oneuptime-token=&lt;YOUR_ONEUPTIME_TELEMETRY_INGEST_TOKEN&gt;" Write each header as name=value and separate headers with ';', or with... | a secret |  | `openTelemetryExporter.headers` | npm start / helm upgrade |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | How OneUptime's own counters and histograms are sent. | text |  | `openTelemetryExporter.metricsTemporality` | npm start / helm upgrade |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | Which of OneUptime's own traces are sent above, as a share from 0 to 1 (0.25 sends one in four). | a number |  | `openTelemetryExporter.tracesSampleRatio` | npm start / helm upgrade |
| `OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO` |  | a number |  | `openTelemetryExporter.ingestTracesSampleRatio` | npm start / helm upgrade |
| `OTEL_TRACES_SAMPLER` | Which of OneUptime's own traces are sent, by one of OpenTelemetry's samplers instead of the two shares above. Empty leaves it to the shares. | always_on, always_off, traceidratio, parentbased_always_on, parentbased_always_off or parentbased_traceidratio |  |  | npm start / helm upgrade |
| `OTEL_TRACES_SAMPLER_ARG` | The share of traces, from 0 to 1, that OTEL_TRACES_SAMPLER sends when it is traceidratio or parentbased_traceidratio. Empty sends them all. | a number, 0 or more |  |  | npm start / helm upgrade |
| `OPENTELEMETRY_PROMETHEUS_PORT` | OneUptime's own metrics in Prometheus's text format, at /metrics on this port (9464 is the usual one), for a Prometheus to scrape - beside the export above... | a whole number |  | `metrics.prometheus.port` | npm start / helm upgrade |
| `GLOBAL_PROBE_1_PROMETHEUS_PORT` |  | text |  |  | npm start / helm upgrade |
| `GLOBAL_PROBE_2_PROMETHEUS_PORT` |  | text |  |  | npm start / helm upgrade |
| `OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT` | Record what OneUptime AI's own calls said - the system prompt, the messages, the tool calls and their results, and the answer - in the telemetry sent above,... | true or false |  | `openTelemetryExporter.captureAiMessageContent` | npm start / helm upgrade |
| `OPENTELEMETRY_WORKFLOW_ATTRIBUTES` | Names the workflow in OneUptime's own metrics of workflow runs, so an alert outside OneUptime can tell which one failed. | true or false |  | `openTelemetryExporter.workflowAttributes` | npm start / helm upgrade |
| `PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | Optional browser RUM exporter configuration. | text |  | `browserOpenTelemetryExporter.endpoint` | npm start / helm upgrade |
| `PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_BROWSER_INGESTION_KEY` |  | text |  | `browserOpenTelemetryExporter.browserIngestionKey` | npm start / helm upgrade |
| `ENABLE_QUEUE_DASHBOARD` | Queue Dashboard When enabled, exposes the queue inspector UI at `/worker/inspect/queue/<QUEUE_DASHBOARD_SECRET>`. | true or false | `false` | `queueDashboard.enabled` | npm start / helm upgrade |
| `QUEUE_DASHBOARD_SECRET` |  | a secret |  | `queueDashboard.secret` | npm start / helm upgrade |
| `DATASTORE_BOOT_WAIT_TIMEOUT_MS` | How long the server waits for PostgreSQL as it starts before it exits. Unset, as long as it takes. It gives Valkey 5 seconds of that time and ClickHouse 15 at most, then starts without the one that does not answer. | a whole number of milliseconds, more than 0 |  |  | npm start / helm upgrade |
| `GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS` | How long one part of the shutdown (the open HTTP connections, the OTLP/gRPC and MQTT listeners) may take, from 1 to 120 seconds and never past GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS. | a whole number of milliseconds, 1000 to 120000 | `5000` |  | npm start / helm upgrade |
| `OPENTELEMETRY_TRACE_PROPAGATION_HOSTS` | Extra comma-separated internal hostnames that outgoing requests may carry W3C traceparent headers to when trace export is active. | text |  |  | npm start / helm upgrade |

## Integrations

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `SLACK_APP_CLIENT_ID` | Connect OneUptime with Slack App | text |  | `slackApp.clientId` | npm start / helm upgrade |
| `SLACK_APP_CLIENT_SECRET` |  | a secret |  | `slackApp.clientSecret` | npm start / helm upgrade |
| `SLACK_APP_SIGNING_SECRET` |  | a secret |  | `slackApp.signingSecret` | npm start / helm upgrade |
| `MICROSOFT_TEAMS_APP_CLIENT_ID` | Microsoft Teams. | text |  | `microsoftTeamsApp.clientId` | npm start / helm upgrade |
| `MICROSOFT_TEAMS_APP_CLIENT_SECRET` |  | a secret |  | `microsoftTeamsApp.clientSecret` | npm start / helm upgrade |
| `MICROSOFT_TEAMS_APP_TENANT_ID` |  | text |  | `microsoftTeamsApp.tenantId` | npm start / helm upgrade |
| `MICROSOFT_TEAMS_CLOUD` |  | text |  | `microsoftTeamsApp.cloud` | npm start / helm upgrade |
| `ZOOM_APP_CLIENT_ID` | Video calls. | text |  | `zoomApp.clientId` | npm start / helm upgrade |
| `ZOOM_APP_CLIENT_SECRET` |  | a secret |  | `zoomApp.clientSecret` | npm start / helm upgrade |
| `ZOOM_APP_WEBHOOK_SECRET_TOKEN` |  | a secret |  | `zoomApp.webhookSecretToken` | npm start / helm upgrade |
| `GOOGLE_MEET_APP_CLIENT_ID` | Google. | text |  | `googleMeetApp.clientId` | npm start / helm upgrade |
| `GOOGLE_MEET_APP_CLIENT_SECRET` |  | a secret |  | `googleMeetApp.clientSecret` | npm start / helm upgrade |
| `MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID` | Microsoft. | text |  | `microsoftTeamsMeetingsApp.clientId` | npm start / helm upgrade |
| `MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET` |  | a secret |  | `microsoftTeamsMeetingsApp.clientSecret` | npm start / helm upgrade |
| `MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID` |  | text |  | `microsoftTeamsMeetingsApp.tenantId` | npm start / helm upgrade |
| `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` | Cloud &gt; Connect. | a secret |  | `cloudConnect.aws.accessKeyId` | npm start / helm upgrade |
| `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY` |  | a secret |  | `cloudConnect.aws.secretAccessKey` | npm start / helm upgrade |
| `SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY` | Whether AWS Security Hub connections (Security Events &gt; Connections) may sign in as this server's own AWS identity, so that no access key is stored. | true or false | `false` | `securityEventConnections.allowServerAwsIdentity` | npm start / helm upgrade |
| `GITHUB_APP_ID` | GitHub App Configuration Create a GitHub App at https://github.com/settings/apps Required for connecting GitHub repositories to OneUptime The GitHub App must... | text |  | `gitHubApp.id` | npm start / helm upgrade |
| `GITHUB_APP_NAME` |  | text |  | `gitHubApp.name` | npm start / helm upgrade |
| `GITHUB_APP_CLIENT_ID` |  | text |  | `gitHubApp.clientId` | npm start / helm upgrade |
| `GITHUB_APP_CLIENT_SECRET` |  | a secret |  | `gitHubApp.clientSecret` | npm start / helm upgrade |
| `GITHUB_APP_PRIVATE_KEY` |  | a secret |  | `gitHubApp.privateKey` | npm start / helm upgrade |
| `GITHUB_APP_WEBHOOK_SECRET` |  | a secret |  | `gitHubApp.webhookSecret` | npm start / helm upgrade |
| `INBOUND_EMAIL_DOMAIN` | The domain configured for inbound email (e.g., inbound.yourdomain.com) | text |  | `inboundEmail.domain` | npm start / helm upgrade |
| `INBOUND_EMAIL_WEBHOOK_SECRET` | Required once INBOUND_EMAIL_DOMAIN is set. | a secret |  | `inboundEmail.webhookSecret` | npm start / helm upgrade |

## OneUptime Cloud only: billing, plans, analytics and marketplaces

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `SUBSCRIPTION_PLAN_BASIC` | Plans This is in the format of... | text |  | `subscriptionPlan.basic` | npm start / helm upgrade |
| `SUBSCRIPTION_PLAN_GROWTH` |  | text |  | `subscriptionPlan.growth` | npm start / helm upgrade |
| `SUBSCRIPTION_PLAN_SCALE` |  | text |  | `subscriptionPlan.scale` | npm start / helm upgrade |
| `SUBSCRIPTION_PLAN_ENTERPRISE` |  | text |  | `subscriptionPlan.enterprise` | npm start / helm upgrade |
| `BILLING_ENABLED` | IS BILLING ENABLED for this installer. | true or false, exactly as written | `false` | `billing.enabled` | npm start / helm upgrade |
| `BILLING_PUBLIC_KEY` | Public and private key for billing provider, usually stripe. | text |  | `billing.publicKey` | npm start / helm upgrade |
| `BILLING_PRIVATE_KEY` |  | a secret |  | `billing.privateKey` | npm start / helm upgrade |
| `BILLING_WEBHOOK_SECRET` | Webhook secret for verifying Stripe webhook events (for automatic invoice emails) Get this from Stripe Dashboard &gt; Developers &gt; Webhooks &gt; Your endpoint &gt;... | a secret |  | `billing.webhookSecret` | npm start / helm upgrade |
| `SMS_DEFAULT_COST_IN_CENTS` |  | a whole number, 0 or more | `0` | `billing.smsDefaultValueInCents` | npm start / helm upgrade |
| `CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE` |  | a whole number, 0 or more | `0` | `billing.callDefaultValueInCentsPerMinute` | npm start / helm upgrade |
| `SMS_HIGH_RISK_COST_IN_CENTS` |  | a whole number, 0 or more | `0` | `billing.smsHighRiskValueInCents` | npm start / helm upgrade |
| `WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS` |  | a whole number, 0 or more | `0` | `billing.whatsAppTextDefaultValueInCents` | npm start / helm upgrade |
| `CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE` |  | a whole number, 0 or more | `0` | `billing.callHighRiskValueInCentsPerMinute` | npm start / helm upgrade |
| `ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN` | This is the number of active monitors allowed in the free plan. | a whole number, 0 or more | `10` | `billing.allowedActiveMonitorCountInFreePlan` | npm start / helm upgrade |
| `WATCHED_TABLES_INCLUDED_PER_PROJECT` | What Data Observability's watched tables cost. | a number, 0 or more |  | `billing.watchedTables.includedPerProject` | npm start / helm upgrade |
| `WATCHED_TABLE_PRICE_IN_USD` | What each table past those costs a month, in USD. | a number, 0 or more |  | `billing.watchedTables.pricePerTableInUSD` | npm start / helm upgrade |
| `WATCHED_TABLE_VOLUME_THRESHOLD` | Past this many tables, each further table costs WATCHED_TABLE_VOLUME_PRICE_IN_USD. | a number, 0 or more |  | `billing.watchedTables.volumeThreshold` | npm start / helm upgrade |
| `WATCHED_TABLE_VOLUME_PRICE_IN_USD` |  | a number, 0 or more |  | `billing.watchedTables.volumePricePerTableInUSD` | npm start / helm upgrade |
| `WATCHED_TABLE_STRIPE_PRICE_ID` | The Stripe price watched tables bill against. | text |  | `billing.watchedTables.stripePriceId` | npm start / helm upgrade |
| `ANALYTICS_KEY` |  | text |  | `analytics.key` | npm start / helm upgrade |
| `ANALYTICS_HOST` |  | text |  | `analytics.host` | npm start / helm upgrade |
| `GOOGLE_TAG_MANAGER_ENABLED` | Google Tag Manager. | true or false | `true` | `analytics.googleTagManager.enabled` | npm start / helm upgrade |
| `GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET` | Google Analytics Measurement Protocol API secret (OneUptime Cloud only). | a secret |  | `analytics.googleAnalytics.measurementProtocolApiSecret` | npm start / helm upgrade |
| `OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL` | Open Source Deployment Webhook This webhook is called when a new self-hosted open source deployment registers. | a secret |  | `openSourceDeployment.webhookUrl` | npm start / helm upgrade |
| `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER` | Notifications Webhook (Slack) This webhook notifies slack when the new user signs up or is created. | a secret |  | `notifications.webhooks.slack.onCreateUser` | npm start / helm upgrade |
| `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT` | This webhook notifies slack when the new project is created. | a secret |  | `notifications.webhooks.slack.onCreateProject` | npm start / helm upgrade |
| `NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT` | This webhook notifies slack when the project is deleted, with the feedback the customer gave for deleting it. | a secret |  | `notifications.webhooks.slack.onDeleteProject` | npm start / helm upgrade |
| `NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE` | This webhook notifies slack when the subscription is updated, and when a project's SMS and call balance or AI balance is refilled or adjusted by a master admin. | a secret |  | `notifications.webhooks.slack.onSubscriptionUpdate` | npm start / helm upgrade |
| `NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK` | This webhook notifies slack of each thumbs up or thumbs down people give an answer from OneUptime AI in Microsoft Teams, with what they wrote - reports of... | a secret |  | `notifications.webhooks.slack.onAiFeedback` | npm start / helm upgrade |
| `AWS_MARKETPLACE_ACCESS_KEY_ID` | Cloud marketplaces (OneUptime Cloud only - billing must be enabled) Sell OneUptime on AWS Marketplace, Microsoft Marketplace (Azure) and Google Cloud... | a secret |  | `cloudMarketplace.aws.accessKeyId` | npm start / helm upgrade |
| `AWS_MARKETPLACE_SECRET_ACCESS_KEY` |  | a secret |  | `cloudMarketplace.aws.secretAccessKey` | npm start / helm upgrade |
| `AWS_MARKETPLACE_PRODUCT_CODE` |  | text |  | `cloudMarketplace.aws.productCode` | npm start / helm upgrade |
| `AWS_MARKETPLACE_EVENTS_SECRET` |  | a secret |  | `cloudMarketplace.aws.eventsSecret` | npm start / helm upgrade |
| `AZURE_MARKETPLACE_TENANT_ID` | Microsoft Marketplace (transactable SaaS offer). | text |  | `cloudMarketplace.azure.tenantId` | npm start / helm upgrade |
| `AZURE_MARKETPLACE_CLIENT_ID` |  | text |  | `cloudMarketplace.azure.clientId` | npm start / helm upgrade |
| `AZURE_MARKETPLACE_CLIENT_SECRET` |  | a secret |  | `cloudMarketplace.azure.clientSecret` | npm start / helm upgrade |
| `GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID` | Google Cloud Marketplace (integrated SaaS). | text |  | `cloudMarketplace.googleCloud.providerId` | npm start / helm upgrade |
| `GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY` |  | a secret |  | `cloudMarketplace.googleCloud.serviceAccountKey` | npm start / helm upgrade |
| `GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME` |  | text |  | `cloudMarketplace.googleCloud.serviceName` | npm start / helm upgrade |
| `GOOGLE_CLOUD_MARKETPLACE_USAGE_METRIC` |  | text |  | `cloudMarketplace.googleCloud.usageMetric` | npm start / helm upgrade |
| `GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL` |  | text |  | `cloudMarketplace.googleCloud.pubSubServiceAccountEmail` | npm start / helm upgrade |
| `GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE` | Optional. | text |  | `cloudMarketplace.googleCloud.signupAudience` | npm start / helm upgrade |
| `GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE` |  | text |  | `cloudMarketplace.googleCloud.pubSubAudience` | npm start / helm upgrade |
| `VERCEL_MARKETPLACE_CLIENT_ID` | Vercel Marketplace (native integration). | text |  | `cloudMarketplace.vercel.clientId` | npm start / helm upgrade |
| `VERCEL_MARKETPLACE_CLIENT_SECRET` |  | a secret |  | `cloudMarketplace.vercel.clientSecret` | npm start / helm upgrade |
| `MARKETING_WEBHOOK_URL` | Marketing conversion webhooks OneUptime does not store conversions. | a secret |  | `marketing.webhook.url` | npm start / helm upgrade |
| `MARKETING_WEBHOOK_SECRET` |  | a secret |  | `marketing.webhook.secret` | npm start / helm upgrade |
| `ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN` | The status pages a project on the Free plan may have, where the server bills its projects. | a whole number, 0 or more | `1` |  | npm start / helm upgrade |
| `ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN` | The status page subscribers a project on the Free plan may have, where the server bills its projects. | a whole number, 0 or more | `100` |  | npm start / helm upgrade |
| `ALLOW_BILLING_WITHOUT_ENTERPRISE` |  | true or false, exactly as written | `false` |  | npm start / helm upgrade |
| `BILLING_METERED_REPORT_CONCURRENCY` | How many projects' metered usage the daily billing report reports to Stripe concurrently. | a whole number, 1 or more | `5` |  | npm start / helm upgrade |
| `BILLING_STRIPE_MIN_INTERVAL_MS` | Minimum spacing in milliseconds between Stripe metered usage writes during the daily billing report pass; 0 disables pacing. | a whole number of milliseconds, 0 or more | `100` |  | npm start / helm upgrade |
| `ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY` |  | a secret |  |  | npm start / helm upgrade |
| `TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS` |  | a whole number, 0 or more | `0` |  | npm start / helm upgrade |

## Development and tests only

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `E2E_TEST_IS_USER_REGISTERED` | Thse env vars are for E2E tests | true or false, exactly as written |  | `cronJobs.e2e.isUserRegistered` | npm start / helm upgrade |
| `E2E_TEST_REGISTERED_USER_EMAIL` |  | a secret |  | `cronJobs.e2e.registeredUserEmail` | npm start / helm upgrade |
| `E2E_TEST_REGISTERED_USER_PASSWORD` |  | a secret |  | `cronJobs.e2e.registeredUserPassword` | npm start / helm upgrade |
| `E2E_TEST_STATUS_PAGE_URL` | If you want to run the E2E tests on a status page, then you need to fill in the URL. | text |  | `cronJobs.e2e.statusPageUrl` | npm start / helm upgrade |
| `E2E_TESTS_FAILED_WEBHOOK_URL` | This URL will be called when the E2E tests fail. | a secret |  | `cronJobs.e2e.failedWebhookUrl` | npm start / helm upgrade |
| `EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E` |  | true or false, exactly as written | `false` |  | npm start / helm upgrade |

## Set by the system OneUptime runs on

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `AI_EVAL_JUDGE_API_KEY` |  | a secret |  |  | npm start / helm upgrade |
| `AI_EVAL_JUDGE_BASE_URL` |  | text |  |  | npm start / helm upgrade |
| `AI_EVAL_LLM_API_KEY` |  | a secret |  |  | npm start / helm upgrade |
| `AI_EVAL_LLM_BASE_URL` |  | text |  |  | npm start / helm upgrade |
| `ALL_PROXY` |  | text |  |  | npm start / helm upgrade |
| `APP_VERSION` |  | text | `unknown` |  | npm start / helm upgrade |
| `AWS_ACCESS_KEY_ID` |  | a secret |  |  | npm start / helm upgrade |
| `AWS_CONFIG_FILE` |  | text |  |  | npm start / helm upgrade |
| `AWS_CONTAINER_AUTHORIZATION_TOKEN` |  | a secret |  |  | npm start / helm upgrade |
| `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE` |  | text |  |  | npm start / helm upgrade |
| `AWS_CONTAINER_CREDENTIALS_FULL_URI` |  | text |  |  | npm start / helm upgrade |
| `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` |  | text |  |  | npm start / helm upgrade |
| `AWS_DEFAULT_REGION` |  | text |  |  | npm start / helm upgrade |
| `AWS_EC2_METADATA_DISABLED` |  | text |  |  | npm start / helm upgrade |
| `AWS_EC2_METADATA_SERVICE_ENDPOINT` |  | text |  |  | npm start / helm upgrade |
| `AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE` |  | text |  |  | npm start / helm upgrade |
| `AWS_PROFILE` |  | text |  |  | npm start / helm upgrade |
| `AWS_REGION` |  | text |  |  | npm start / helm upgrade |
| `AWS_ROLE_ARN` |  | text |  |  | npm start / helm upgrade |
| `AWS_ROLE_SESSION_NAME` |  | text |  |  | npm start / helm upgrade |
| `AWS_SECRET_ACCESS_KEY` |  | a secret |  |  | npm start / helm upgrade |
| `AWS_SESSION_TOKEN` |  | a secret |  |  | npm start / helm upgrade |
| `AWS_SHARED_CREDENTIALS_FILE` |  | text |  |  | npm start / helm upgrade |
| `AWS_WEB_IDENTITY_TOKEN_FILE` |  | text |  |  | npm start / helm upgrade |
| `AZURE_CLIENT_ID` |  | text |  |  | npm start / helm upgrade |
| `AZURE_CLIENT_SECRET` |  | a secret |  |  | npm start / helm upgrade |
| `AZURE_FEDERATED_TOKEN_FILE` |  | text |  |  | npm start / helm upgrade |
| `AZURE_TENANT_ID` |  | text |  |  | npm start / helm upgrade |
| `BACKUP_POSTGRES_BIN_DIR` |  | text |  |  | npm start / helm upgrade |
| `CHART_FINDINGS_FILE` |  | text |  |  | npm start / helm upgrade |
| `DATABASE_POOLER` |  | text |  |  | npm start / helm upgrade |
| `DATA_SECURITY_MODEL_DIRECTORY` |  | text |  |  | npm start / helm upgrade |
| `GIT_SHA` |  | text | `unknown` |  | npm start / helm upgrade |
| `HELM_RELEASE_NAME` |  | text |  |  | npm start / helm upgrade |
| `HOME` |  | text |  |  | npm start / helm upgrade |
| `HOSTNAME` |  | text |  |  | npm start / helm upgrade |
| `IDENTITY_HEADER` |  | a secret |  |  | npm start / helm upgrade |
| `JEST_WORKER_ID` |  | text |  |  | npm start / helm upgrade |
| `K8S_CLUSTER_NAME` |  | text |  |  | npm start / helm upgrade |
| `K8S_DEPLOYMENT_NAME` |  | text |  |  | npm start / helm upgrade |
| `KUBERNETES_SERVICE_HOST` |  | text |  |  | npm start / helm upgrade |
| `KUBERNETES_SERVICE_PORT` |  | text |  |  | npm start / helm upgrade |
| `LD_LIBRARY_PATH` |  | text |  |  | npm start / helm upgrade |
| `NODE_NAME` |  | text |  |  | npm start / helm upgrade |
| `NODE_OPTIONS` |  | text |  |  | npm start / helm upgrade |
| `NODE_TLS_REJECT_UNAUTHORIZED` |  | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_CLICKHOUSE_SHARDS` | The shards ClickHouse spreads its data over, as the Helm chart tells the capacity plan on OneUptime Health &gt; Capacity. | a whole number, 1 or more | `1` |  | npm start / helm upgrade |
| `ONEUPTIME_CLICKHOUSE_VOLUME_SETTING` | The Helm chart's value that sizes ClickHouse's volume, for the helm upgrade the capacity plan on OneUptime Health &gt; Capacity prints. | clickhouse.persistence.size or clickhouseOperator.altinity.persistence.size, exactly as written |  |  | npm start / helm upgrade |
| `ONEUPTIME_CLICKHOUSE_VOLUME_SIZE` | The size the Helm chart's values give ClickHouse's volume, for the capacity plan on OneUptime Health &gt; Capacity. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_EDITION` |  | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_EE_DIR` |  | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_HELM_CHART_VERSION` | The Helm chart's version, for the helm upgrade the capacity plan on OneUptime Health &gt; Capacity prints. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_SCALE` | The Helm chart's scale value as set: empty for the chart's stock defaults, auto or a profile. | auto, small, medium, large or petabyte |  |  | npm start / helm upgrade |
| `ONEUPTIME_SCALE_PROFILE` | The scale profile the Helm chart runs: the one set, or the one auto chose; none for the chart's stock defaults. | none, small, medium, large or petabyte |  |  | npm start / helm upgrade |
| `OTEL_BLRP_EXPORT_TIMEOUT` | The most milliseconds sending a batch of OneUptime's own log lines over OTLP may take. | a whole number, 1000 to 300000 | `30000` |  | npm start / helm upgrade |
| `OTEL_BLRP_MAX_EXPORT_BATCH_SIZE` | How many of its own log lines OneUptime sends over OTLP at once, at most as many as wait. | a whole number, 64 to 16384 | `1024` |  | npm start / helm upgrade |
| `OTEL_BLRP_MAX_QUEUE_SIZE` | How many of OneUptime's own log lines wait at most to be sent over OTLP. One more takes the place of the oldest, which is lost. | a whole number, 2048 to 262144 | `16384` |  | npm start / helm upgrade |
| `OTEL_BLRP_SCHEDULE_DELAY` | How many milliseconds OneUptime's own log lines wait for more, to be sent over OTLP together. | a whole number, 100 to 60000 | `1000` |  | npm start / helm upgrade |
| `OTEL_BSP_EXPORT_TIMEOUT` | The most milliseconds sending a batch of OneUptime's own spans over OTLP may take. | a whole number, 1000 to 300000 | `30000` |  | npm start / helm upgrade |
| `OTEL_BSP_MAX_EXPORT_BATCH_SIZE` | How many of its own spans OneUptime sends over OTLP at once, at most as many as wait. | a whole number, 64 to 16384 | `2048` |  | npm start / helm upgrade |
| `OTEL_BSP_MAX_QUEUE_SIZE` | How many of OneUptime's own spans wait at most to be sent over OTLP. One more takes the place of the oldest, which is lost. | a whole number, 2048 to 262144 | `32768` |  | npm start / helm upgrade |
| `OTEL_BSP_SCHEDULE_DELAY` | How many milliseconds OneUptime's own spans wait for more, to be sent over OTLP together. | a whole number, 100 to 60000 | `1000` |  | npm start / helm upgrade |
| `OTEL_EXPORTER_OTLP_HEADERS` |  | a secret |  |  | npm start / helm upgrade |
| `OTEL_METRIC_EXPORT_INTERVAL` |  | text |  |  | npm start / helm upgrade |
| `OTEL_METRIC_EXPORT_TIMEOUT` |  | text |  |  | npm start / helm upgrade |
| `PATH` |  | text |  |  | npm start / helm upgrade |
| `PGOPTIONS` |  | text |  |  | npm start / helm upgrade |
| `PGSSLMODE` |  | text |  |  | npm start / helm upgrade |
| `PLAYWRIGHT_BROWSERS_PATH` |  | text |  |  | npm start / helm upgrade |
| `POD_NAME` |  | text |  |  | npm start / helm upgrade |
| `POD_NAMESPACE` |  | text |  |  | npm start / helm upgrade |
| `POD_UID` |  | text |  |  | npm start / helm upgrade |
| `POSTGRES_VOLUME_SIZE_SETTING` |  | text |  |  | npm start / helm upgrade |
| `TZ` |  | text |  |  | npm start / helm upgrade |
| `UV_THREADPOOL_SIZE` |  | text |  |  | npm start / helm upgrade |
| `all_proxy` |  | text |  |  | npm start / helm upgrade |
| `http_proxy` |  | text |  |  | npm start / helm upgrade |
| `https_proxy` |  | text |  |  | npm start / helm upgrade |
| `no_proxy` |  | text |  |  | npm start / helm upgrade |

## Set by OneUptime for each container

| Setting | What it is for | Value | Default | Helm value | A change needs |
| --- | --- | --- | --- | --- | --- |
| `APP_ROLE` |  | text |  |  | npm start / helm upgrade |
| `DISABLE_TELEMETRY` | Whether a service leaves out sending its own traces, logs and metrics. OneUptime sets it for each service from DISABLE_TELEMETRY_FOR_APP, DISABLE_TELEMETRY_FOR_PROBE and the like. | true or false | `false` |  | npm start / helm upgrade |
| `ENABLED_FEATURES` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_AWS_REGION` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID` |  | text |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY` |  | a secret |  |  | npm start / helm upgrade |
| `ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME` |  | text |  |  | npm start / helm upgrade |
| `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS` | How long a service has to finish its work as it stops, in milliseconds. OneUptime sets it for each service, inside the time Docker Compose or Kubernetes gives it before stopping it. | text |  |  | npm start / helm upgrade |
| `INSTALLED_WITH` | How this server was installed, for the guides it links to: the compose files and the Helm chart each set it. | text |  |  | npm start / helm upgrade |
| `NGINX_PROXY_PROTOCOL` |  | true or false, exactly as written |  |  | npm start / helm upgrade |
| `NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES` |  | text |  |  | npm start / helm upgrade |
| `NGINX_TRUSTED_EDGE_ADDRESSES` |  | text |  |  | npm start / helm upgrade |
| `NGINX_TRUSTED_EDGE_ONLY` |  | true or false, exactly as written |  |  | npm start / helm upgrade |
| `NODE_ENV` |  | text | `production` |  | npm start / helm upgrade |
| `NODE_EXTRA_CA_CERTS` |  | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_COMPOSE_FILE` | The COMPOSE_FILE npm start ran Docker Compose with: docker-compose.base.yml hands it to the app, for the config.env lines the capacity plan on OneUptime Health &gt; Capacity prints. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_COMPOSE_PATH_SEPARATOR` | The COMPOSE_PATH_SEPARATOR npm start ran Docker Compose with, for the capacity plan on OneUptime Health &gt; Capacity. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_COMPOSE_PROFILES` | The COMPOSE_PROFILES npm start ran Docker Compose with, for the capacity plan on OneUptime Health &gt; Capacity. | text |  |  | npm start / helm upgrade |
| `ONEUPTIME_COMPOSE_SCALE_OVERLAY` | Whether the app runs with the scale overlay, docker-compose.scale.yml, which sets it: for the capacity plan on OneUptime Health &gt; Capacity. | true or false | `false` |  | npm start / helm upgrade |
| `ONEUPTIME_URL` |  | text |  |  | npm start / helm upgrade |
| `PORT` | The port a service listens on inside its container. OneUptime sets it for each service: ONEUPTIME_HTTP_PORT is the port OneUptime is published on. | text |  |  | npm start / helm upgrade |
| `PROBE_INGEST_URL` |  | text |  |  | npm start / helm upgrade |
| `RUN_DATABASE_MIGRATIONS_ON_BOOT` |  | true or false | `true` |  | npm start / helm upgrade |
| `TELEMETRY_WAL_HANDOFF_URL` | Where a pod hands the telemetry its write-ahead log still holds as it stops, when ClickHouse did not take it (#14872): the Kubernetes Service of pods that take telemetry, which keep it in their logs and write it to ClickHouse. The Helm chart sets it on the app's, the ingest's and the workers' pods; Docker Compose keeps the log on a volume instead (TELEMETRY_WAL_DIR). | an address |  |  | npm start / helm upgrade |
| `UPDATE_CHANNEL` | The release channel the update check offers releases of (#12895): Docker Compose sets it to APP_TAG, the chart to updateCheck.channel. | text |  | `updateCheck.channel` | npm start / helm upgrade |

## Families of names

| Names | What they are |
| --- | --- |
| `OTEL_...` | OpenTelemetry's own settings, which its SDK reads. OneUptime's are the `OPENTELEMETRY_EXPORTER_OTLP_...` settings. |
| `AWS_...` | The AWS SDK's own settings, such as the credentials of an IAM role. |
| `SUBSCRIPTION_PLAN_...` | OneUptime Cloud's plans, each read by its name: SUBSCRIPTION_PLAN_BASIC, SUBSCRIPTION_PLAN_GROWTH and the others. |
| `ENTERPRISE_MARKETPLACE...` | Set by the Helm chart on an install from a cloud marketplace: the marketplace and the order it bills. |
| `PROBE_...` | A probe's own settings, which Docker Compose sets from `GLOBAL_PROBE_1_...` and `GLOBAL_PROBE_2_...`, and the Helm chart from probes.&lt;name&gt;. |
| `ONEUPTIME_RUNNER_...` | The Runner's own settings, which Docker Compose sets from `GLOBAL_RUNNER_...` and the Helm chart from globalRunner. |
| `COMPOSE_...` | Docker Compose's own settings, such as COMPOSE_PROFILES and COMPOSE_FILE, which npm start passes to it. |
| `DOCKER_...` | The docker command's own settings, such as DOCKER_HOST, which npm start passes to it. |

## Settings OneUptime no longer reads

Nothing reads these any more, so they do nothing: delete them where you set them. OneUptime names each one it finds set when it starts, and so do `npm start`, `npm run doctor`, `oneuptime doctor` and the Helm chart; `npm run update` names each line of one `config.env` still has.

| Setting | Why it does nothing | Helm value it had | Last in |
| --- | --- | --- | --- |
| `AIRTABLE_API_KEY` | Nothing in OneUptime uses Airtable. |  | 18.7.0 |
| `AIRTABLE_BASE_ID` | Nothing in OneUptime uses Airtable. |  | 18.7.0 |
| `APP_NODE_MAX_HEAP_MB` | OneUptime's services run no Node.js any more, so there is no heap to size. | `app.nodeMaxHeapMb`, `ingest.nodeMaxHeapMb`, `home.nodeMaxHeapMb` | 18.7.0 |
| `AUDIT_LOG_WRITE_IN_QUEUE` | OneUptime always queues the audit log entries of a change, and a worker writes them to ClickHouse, so there is nothing to switch. |  | 18.7.0 |
| `AVERAGE_EXCEPTION_ROW_SIZE_IN_BYTES` | OneUptime meters exception usage from ClickHouse's own size of each exception, so there is no average to set. | `billing.telemetry.averageExceptionRowSizeInBytes` | 18.7.0 |
| `AVERAGE_LOG_ROW_SIZE_IN_BYTES` | OneUptime meters log usage from ClickHouse's own size of each log, so there is no average to set. | `billing.telemetry.averageLogRowSizeInBytes` | 18.7.0 |
| `AVERAGE_METRIC_ROW_SIZE_IN_BYTES` | OneUptime meters metric usage from ClickHouse's own size of each data point, so there is no average to set. | `billing.telemetry.averageMetricRowSizeInBytes` | 18.7.0 |
| `AVERAGE_PROFILE_ROW_SIZE_IN_BYTES` | OneUptime meters profile usage from ClickHouse's own size of each profile and of its samples, so there is no average to set. | `billing.telemetry.averageProfileRowSizeInBytes` | 18.7.0 |
| `AVERAGE_PROFILE_SAMPLE_ROW_SIZE_IN_BYTES` | OneUptime meters profile usage from ClickHouse's own size of each profile and of its samples, so there is no average to set. | `billing.telemetry.averageProfileSampleRowSizeInBytes` | 18.7.0 |
| `AVERAGE_SECURITY_EVENT_ROW_SIZE_IN_BYTES` | OneUptime meters security event usage from ClickHouse's own size of each event, so there is no average to set. |  | 18.7.0 |
| `AVERAGE_SESSION_REPLAY_SESSION_SIZE_IN_BYTES` | OneUptime meters session replay usage from each recording's size, so there is no average to set. |  | 18.7.0 |
| `AVERAGE_SPAN_ROW_SIZE_IN_BYTES` | OneUptime meters span usage from ClickHouse's own size of each span, so there is no average to set. | `billing.telemetry.averageSpanRowSizeInBytes` | 18.7.0 |
| `CALL_PROVIDER` | OneUptime takes the call provider from GLOBAL_CALL_PROVIDER, or else from the Call and SMS settings in the Admin Dashboard. |  | 18.7.0 |
| `CLICKHOUSE_COMPRESSION_RESPONSE` | OneUptime does not ask ClickHouse to compress its answers, so there is nothing to turn off. |  | 18.7.0 |
| `CLICKHOUSE_CONNECT_NON_FATAL` | OneUptime always starts without ClickHouse when it does not answer, and uses it as soon as it does, so there is nothing to switch. |  | 18.7.0 |
| `CLICKHOUSE_INSERT_JSON_COMPACT` | OneUptime sends rows to ClickHouse as JSONEachRow, the format this setting switched back to, so there is nothing to switch. |  | 18.7.0 |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | OneUptime's services run no Node.js any more, so there is no heap to size. | `criticalWorker.nodeMaxHeapMb` | 18.7.0 |
| `DATABASE_MIGRATIONS_HOST` | The commands that wrote a database migration from the models are gone: a migration is an SQL file in the repository. |  | 18.7.0 |
| `DATABASE_MIGRATIONS_PORT` | The commands that wrote a database migration from the models are gone: a migration is an SQL file in the repository. |  | 18.7.0 |
| `DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS` | A job waits for a PostgreSQL connection as long as a request does: DATABASE_CONNECTION_TIMEOUT_MS sets both. |  | 18.7.0 |
| `DISABLE_TELEMETRY_FOR_TEST_SERVER` | The test server sends no telemetry of its own, so there is nothing to turn off. | `testServer.disableTelemetryCollection` | 18.7.0 |
| `ENABLE_PROFILING` | OneUptime's services have no profiler, so there is nothing to turn on. |  | 18.7.0 |
| `ENABLE_PROFILING_FOR_APP` | OneUptime's services have no profiler, so there is nothing to turn on. | `app.enableProfiling`, `worker.enableProfiling`, `criticalWorker.enableProfiling`, `telemetryWriter.enableProfiling`, `ingest.enableProfiling`, `home.enableProfiling` | 18.7.0 |
| `ENABLE_PROFILING_FOR_PROBE` | OneUptime's services have no profiler, so there is nothing to turn on. | `probes.*.enableProfiling` | 18.7.0 |
| `ENABLE_PROFILING_FOR_RUNNER` | OneUptime's services have no profiler, so there is nothing to turn on. | `globalRunner.enableProfiling` | 18.7.0 |
| `ENABLE_PROFILING_FOR_TEST_SERVER` | The test server has no profiler, so there is nothing to turn on. | `testServer.enableProfiling` | 18.7.0 |
| `ERROR_STACK_TRACE_LIMIT` | OneUptime's server is written in Rust, and the scripts it runs report errors without a stack trace, so there is no stack trace depth to set. |  | 18.7.0 |
| `EXIT_ON_UNCAUGHT_EXCEPTION` | OneUptime's server is written in Rust, not run by Node.js: a panic, the only error its code does not handle, ends the request or the job it happened in, and the server keeps running. |  | 18.7.0 |
| `EXIT_ON_UNHANDLED_REJECTION` | OneUptime's server is written in Rust, not run by Node.js, so it has no unhandled promise rejections to exit on. |  | 18.7.0 |
| `FLUENT_LOGS_CONCURRENCY` | Nothing in OneUptime read it. |  | 18.4.0 |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | OneUptime's services run no Node.js any more, so there is no heap to size. | `probes.*.nodeMaxHeapMb` | 18.7.0 |
| `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB` | OneUptime's services run no Node.js any more, so there is no heap to size. |  | 18.7.0 |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_DISK_BYTES` | Docker Compose's probe-2 has no browser runner, so it runs no browsers to cap. |  | 18.7.0 |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` | Docker Compose's probe-2 has no browser runner, so it runs no browsers to cap. |  | 18.7.0 |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | OneUptime's services run no Node.js any more, so there is no heap to size. | `globalRunner.nodeMaxHeapMb` | 18.7.0 |
| `INBOUND_EMAIL_PROVIDER` | SendGrid is the only inbound email provider OneUptime supports, so there is nothing to choose. | `inboundEmail.provider` | 18.7.0 |
| `INGRESS_NODE_MAX_HEAP_MB` | OneUptime's services run no Node.js any more, so there is no heap to size. | `nginx.nodeMaxHeapMb` | 18.7.0 |
| `MQTT_BATCH_MAX_PENDING_MIB` | OneUptime hands each MQTT publish to its telemetry writer as it arrives, so no publishes wait in a batch (#14688). |  | 18.7.0 |
| `MQTT_BATCH_MAX_WAIT_MS` | OneUptime hands each MQTT publish to its telemetry writer as it arrives, so no publishes wait in a batch (#14688). |  | 18.7.0 |
| `NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS` | OneUptime reads the server's notification settings for each message it sends, and what email events are checked with for each event, so there is no cache to size. |  | 18.7.0 |
| `PUBSUB_BATCH_MAX_PENDING_MIB` | OneUptime writes each Pub/Sub push to its telemetry writer as it arrives, and answers 503 when the writer is full, so no pushes wait in a batch. |  | 18.7.0 |
| `RECORD_CREATED_FOLLOW_UP_IN_QUEUE` | OneUptime always queues a new record's follow-up steps in PostgreSQL, so there is nothing to switch. |  | 18.7.0 |
| `REDIS_IP_FAMILY` | OneUptime connects to each address Valkey's host name resolves to, IPv4 and IPv6, in turn, so there is no address family to choose. |  | 18.7.0 |
| `REDIS_QUEUE_DB` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `REDIS_QUEUE_HOST` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `REDIS_QUEUE_PASSWORD` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `REDIS_QUEUE_PORT` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `REDIS_QUEUE_SENTINELS` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `REDIS_QUEUE_SENTINEL_NAME` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `REDIS_QUEUE_SENTINEL_PASSWORD` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `REDIS_QUEUE_SENTINEL_USERNAME` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `REDIS_QUEUE_USERNAME` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `SESSION_REPLAY_INLINE_STAGING_MAX_BYTES` | OneUptime stores each session replay chunk while it answers the request, so no replay body is staged. | `sessionReplay.inlineStagingMaxBytes` | 18.7.0 |
| `SESSION_REPLAY_WORKER_CONCURRENCY` | OneUptime stores each session replay chunk while it answers the request, and its replay worker only drains the chunks a Node.js release left queued, so there is no replay worker to size. | `sessionReplay.workerConcurrency` | 18.7.0 |
| `SMTP_MAX_TRANSPORTER_POOLS` | OneUptime opens an SMTP session for each email and keeps none open between them, so there are no connection pools to cap. |  | 18.7.0 |
| `SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_RUNS_PER_JOB` | OneUptime runs one run of each subscriber notification job at a time, so there are no overlapping runs to bound. |  | 18.7.0 |
| `TELEMETRY_BODY_STORE_COMPRESS` | OneUptime decodes telemetry while it answers the request, so no request body is staged in Valkey. |  | 18.7.0 |
| `TELEMETRY_BODY_TTL_SECONDS` | OneUptime decodes telemetry while it answers the request, so no request body is staged in Valkey. |  | 18.7.0 |
| `TELEMETRY_COMPATIBLE_INGEST_THREADS` | OneUptime translates requests to its compatible endpoints on all of its runtime's threads, so there is no pool of threads to size. |  | 18.7.0 |
| `TELEMETRY_ERROR_CLASS_ENABLED` | OneUptime logs its own errors without the Node server's classes of fault, so there is nothing to switch off. |  | 18.7.0 |
| `TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE` | OneUptime writes the rows of a request to its telemetry WAL in parts of about TELEMETRY_FANIN_MAX_BATCH_BYTES, so there is no batch size per signal. The same setting caps each insert into ClickHouse. |  | 18.7.0 |
| `TELEMETRY_EXCEPTION_UPSERT_FLUSH_MS` | OneUptime writes each batch's exception counts to PostgreSQL as it goes, so there is no buffer to flush. |  | 18.7.0 |
| `TELEMETRY_EXCEPTION_UPSERT_MAX_PENDING` | OneUptime writes each batch's exception counts to PostgreSQL as it goes, so there is no buffer to flush. |  | 18.7.0 |
| `TELEMETRY_FANIN_HOLD_MAX_MS` | OneUptime keeps on disk each insert ClickHouse could not take and retries it until ClickHouse takes it, setting aside only rows ClickHouse rejects as malformed, so there is no time limit to hold it for. |  | 18.7.0 |
| `TELEMETRY_FANIN_HOLD_RETRY_MAX_DELAY_MS` | OneUptime has no separate held phase: TELEMETRY_FANIN_RETRY_MAX_DELAY_MS paces every retry. |  | 18.7.0 |
| `TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY` | OneUptime inserts each session replay chunk as it arrives, so replay rows are never batched. | `app.telemetryFanInMaxBatchRowsSessionReplay`, `worker.telemetryFanInMaxBatchRowsSessionReplay`, `telemetryWriter.telemetryFanInMaxBatchRowsSessionReplay` | 18.7.0 |
| `TELEMETRY_FANIN_MAX_PENDING_ROWS` | OneUptime bounds the telemetry it holds by bytes, which TELEMETRY_FANIN_MAX_PENDING_BYTES sets, not by rows. | `app.telemetryFanInMaxPendingRows`, `worker.telemetryFanInMaxPendingRows`, `telemetryWriter.telemetryFanInMaxPendingRows` | 18.7.0 |
| `TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS` | OneUptime keeps on disk each insert ClickHouse could not take and retries it until ClickHouse takes it, setting aside only rows ClickHouse rejects as malformed, so there is no limit of attempts. | `app.telemetryFanInRetryMaxAttempts`, `worker.telemetryFanInRetryMaxAttempts`, `telemetryWriter.telemetryFanInRetryMaxAttempts` | 18.7.0 |
| `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` | Telemetry waits in a buffer on the disk of the server that took it, not in a queue: once that buffer is half full, OneUptime refuses a project that holds half of it, so there is no number of batches to set. | `telemetry.projectQueueLimit` | 18.7.0 |
| `TELEMETRY_LOG_FLUSH_BATCH_SIZE` | OneUptime writes the rows of a request to its telemetry WAL in parts of about TELEMETRY_FANIN_MAX_BATCH_BYTES, so there is no batch size per signal. The same setting caps each insert into ClickHouse. |  | 18.7.0 |
| `TELEMETRY_METRIC_FLUSH_BATCH_SIZE` | OneUptime writes the rows of a request to its telemetry WAL in parts of about TELEMETRY_FANIN_MAX_BATCH_BYTES, so there is no batch size per signal. The same setting caps each insert into ClickHouse. |  | 18.7.0 |
| `TELEMETRY_PROFILE_FLUSH_BATCH_SIZE` | OneUptime writes the rows of a request to its telemetry WAL in parts of about TELEMETRY_FANIN_MAX_BATCH_BYTES, so there is no batch size per signal. The same setting caps each insert into ClickHouse. |  | 18.7.0 |
| `TELEMETRY_PROFILE_SAMPLE_FLUSH_BATCH_SIZE` | OneUptime writes the rows of a request to its telemetry WAL in parts of about TELEMETRY_FANIN_MAX_BATCH_BYTES, so there is no batch size per signal. The same setting caps each insert into ClickHouse. |  | 18.7.0 |
| `TELEMETRY_TRACE_FLUSH_BATCH_SIZE` | OneUptime writes the rows of a request to its telemetry WAL in parts of about TELEMETRY_FANIN_MAX_BATCH_BYTES, so there is no batch size per signal. The same setting caps each insert into ClickHouse. |  | 18.7.0 |
| `TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN` | OneUptime always meters each day's usage from ClickHouse's own size of each row (byteSize), and has no switch to estimate it from row counts instead. |  | 18.7.0 |
| `TELEMETRY_USAGE_TRACKER_FLUSH_MS` | OneUptime does not count usage as telemetry arrives yet, so there is nothing to flush (#14517). |  | 18.7.0 |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | OneUptime's services run no Node.js any more, so there is no heap to size. | `telemetryWriter.nodeMaxHeapMb` | 18.7.0 |
| `VALKEY_IP_FAMILY` | OneUptime connects to each address Valkey's host name resolves to, IPv4 and IPv6, in turn, so there is no address family to choose. | `externalValkey.ipFamily`, `valkey.ipFamily` | 18.7.0 |
| `VALKEY_QUEUE_DB` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. | `externalValkey.queue.database` | 18.7.0 |
| `VALKEY_QUEUE_HOST` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. | `valkey.queue.enabled`, `valkey.queue.master.persistence.size`, `externalValkey.queue.host` | 18.7.0 |
| `VALKEY_QUEUE_PASSWORD` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. | `valkey.queue.auth.password`, `valkey.queue.auth.existingSecret.name`, `externalValkey.queue.password`, `externalValkey.queue.existingSecret.name` | 18.7.0 |
| `VALKEY_QUEUE_PASSWORD_FILE` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `VALKEY_QUEUE_PORT` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. | `externalValkey.queue.port` | 18.7.0 |
| `VALKEY_QUEUE_SENTINELS` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. | `externalValkey.queue.sentinel.enabled`, `externalValkey.queue.sentinel.nodes` | 18.7.0 |
| `VALKEY_QUEUE_SENTINEL_NAME` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. | `externalValkey.queue.sentinel.masterName` | 18.7.0 |
| `VALKEY_QUEUE_SENTINEL_PASSWORD` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. | `externalValkey.queue.sentinel.password`, `externalValkey.queue.sentinel.existingSecret.name` | 18.7.0 |
| `VALKEY_QUEUE_SENTINEL_PASSWORD_FILE` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `VALKEY_QUEUE_SENTINEL_USERNAME` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. |  | 18.7.0 |
| `VALKEY_QUEUE_USERNAME` | OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them. | `externalValkey.queue.username` | 18.7.0 |
| `WORKER_NODE_MAX_HEAP_MB` | OneUptime's services run no Node.js any more, so there is no heap to size. | `worker.nodeMaxHeapMb` | 18.7.0 |
